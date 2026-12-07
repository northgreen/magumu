//! 局部读集与投递增量；提交前核对，随后一次合并。
use crate::*;
use sha2::{Digest, Sha256};
use std::fmt::{Debug, Write};

type Stamp = [u8; 32];

struct StampWriter(Sha256);
impl Write for StampWriter {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.update(text.as_bytes());
        Ok(())
    }
}

// Debug 合同值按字段顺序直接流入摘要，避免分配序列化正文。
fn stamp(items: impl IntoIterator<Item = impl Debug>) -> Stamp {
    let mut writer = StampWriter(Sha256::new());
    for item in items {
        write!(&mut writer, "{item:?};").expect("摘要写入始终成功");
    }
    writer.0.finalize().into()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Selection {
    Session { agent: Id, session: Id },
    Input { session: Id, input: Id },
    Removed { group: Id },
}
impl Selection {
    pub(crate) fn matches(
        &self,
        state: &State,
        message: &GroupMessage,
        delivery: &Delivery,
    ) -> bool {
        match *self {
            Self::Session { agent, session } => {
                delivery.agent == agent
                    && delivery.session == session
                    && !matches!(
                        delivery.state,
                        DeliveryState::Processed { .. }
                    )
            }
            Self::Input { session, input } => {
                delivery.session == session && delivery.input == input
            }
            Self::Removed { group } => {
                message.group == group
                    && !matches!(
                        delivery.state,
                        DeliveryState::Processed { .. }
                    )
                    && state.groups.iter().find(|g| g.id == group).is_none_or(
                        |g| {
                            !g.members.iter().any(|m| {
                                m.agent == delivery.agent && effective(m)
                            })
                        },
                    )
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Read {
    Group(Id),
    Message(Id),
    Identity(Id),
    Root(Id),
    Routes(Id, Id),
    Selection(Selection),
    Origin(Id, usize),
}
impl Read {
    fn stamp(&self, state: &State) -> Stamp {
        match *self {
            Self::Group(id) => {
                stamp(state.groups.iter().filter(|g| g.id == id))
            }
            Self::Message(id) => {
                stamp(state.messages.iter().filter(|m| m.id == id))
            }
            Self::Identity(id) => stamp(
                state
                    .messages
                    .iter()
                    .filter(|m| m.id == id)
                    .map(|m| (m.id, m.group, m.root, m.hops, m.reply_to)),
            ),
            Self::Root(root) => stamp(
                state
                    .messages
                    .iter()
                    .filter(|m| m.root == root)
                    .map(|m| (m.id, m.deliveries.len())),
            ),
            Self::Routes(group, message) => stamp(
                state
                    .routes
                    .iter()
                    .filter(|r| r.group == group && r.message == message),
            ),
            Self::Selection(ref selection) => {
                stamp(state.messages.iter().flat_map(|m| {
                    m.deliveries.iter().filter_map(|d| {
                        selection
                            .matches(state, m, d)
                            .then_some((m.id, m.group, d))
                    })
                }))
            }
            Self::Origin(session, ordinal) => stamp(
                state
                    .origins
                    .iter()
                    .filter(|o| o.session == session && o.ordinal == ordinal),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct DeliveryChange {
    message: Id,
    group: Id,
    previous: Delivery,
    next: Delivery,
}

/// 只包含本次触及的新消息、路由、投递及来源记录。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeliveryDelta {
    messages: Vec<GroupMessage>,
    route: Option<(RoutingDecision, Vec<Delivery>)>,
    changes: Vec<DeliveryChange>,
    origins: Vec<Origin>,
}
impl DeliveryDelta {
    fn merge(self, state: &mut State) {
        for change in self.changes {
            let target = state
                .messages
                .iter_mut()
                .find(|m| m.id == change.message && m.group == change.group)
                .and_then(|m| {
                    m.deliveries.iter_mut().find(|d| **d == change.previous)
                })
                .expect("提交预检已确认目标投递保持原样");
            *target = change.next;
        }
        if let Some((decision, deliveries)) = self.route {
            let message = state
                .messages
                .iter_mut()
                .find(|m| m.id == decision.message && m.group == decision.group)
                .expect("提交预检已确认路由原消息存在");
            message.deliveries.extend(deliveries);
            state.routes.push(decision);
        }
        state.messages.extend(self.messages);
        state.origins.extend(self.origins);
    }
}

/// 保存真实依赖摘要与局部增量的候选。
#[derive(Clone, Debug, PartialEq)]
pub struct DeliveryCandidate {
    reads: Vec<(Read, Stamp)>,
    /// 本次触及的实体增量，使用 apply_to 合并到当前群状态。
    pub next: DeliveryDelta,
    /// 宿主须与增量一起提交的队列及取消效果。
    pub effects: Vec<DeliveryEffect>,
}
impl DeliveryCandidate {
    pub(crate) fn new() -> Self {
        Self {
            reads: vec![],
            next: DeliveryDelta::default(),
            effects: vec![],
        }
    }

    fn observe(&mut self, state: &State, read: Read) {
        let value = read.stamp(state);
        self.reads.push((read, value));
    }

    pub(crate) fn group(&mut self, state: &State, group: Id) {
        self.observe(state, Read::Group(group));
    }

    pub(crate) fn message(&mut self, state: &State, message: Id) {
        self.observe(state, Read::Message(message));
    }

    pub(crate) fn selection(&mut self, state: &State, selection: Selection) {
        self.observe(state, Read::Selection(selection));
    }

    pub(crate) fn replace(
        &mut self,
        message: &GroupMessage,
        previous: &Delivery,
        next: Delivery,
    ) {
        self.next.changes.push(DeliveryChange {
            message: message.id,
            group: message.group,
            previous: previous.clone(),
            next,
        });
    }

    pub(crate) fn origin(&mut self, state: &State, origin: Origin) {
        self.observe(state, Read::Origin(origin.session, origin.ordinal));
        if !state.origins.iter().any(|old| {
            old.session == origin.session && old.ordinal == origin.ordinal
        }) {
            self.next.origins.push(origin);
        }
    }

    pub(crate) fn post(&mut self, state: &State, message: GroupMessage) {
        self.group(state, message.group);
        self.observe(state, Read::Identity(message.id));
        self.observe(state, Read::Root(message.root));
        if message.root != message.id {
            self.observe(state, Read::Identity(message.root));
        }
        if let Some(reply) = message.reply_to {
            self.observe(state, Read::Identity(reply));
        }
        self.next.messages.push(message);
    }

    pub(crate) fn route(
        &mut self,
        state: &State,
        decision: RoutingDecision,
        deliveries: Vec<Delivery>,
        root: Id,
    ) {
        self.group(state, decision.group);
        self.message(state, decision.message);
        self.observe(state, Read::Root(root));
        self.observe(state, Read::Routes(decision.group, decision.message));
        self.next.route = Some((decision, deliveries));
    }

    /// 核对实际读取的实体及集合；无关群变化保持候选有效。
    pub fn is_current(&self, state: &State) -> bool {
        self.reads
            .iter()
            .all(|(read, expected)| read.stamp(state) == *expected)
            && self.next.changes.iter().all(|change| {
                state
                    .messages
                    .iter()
                    .find(|m| m.id == change.message && m.group == change.group)
                    .is_some_and(|m| m.deliveries.contains(&change.previous))
            })
    }

    /// 全部读集通过后合并增量并返回效果；失配时保持原状态。
    ///
    /// 宿主在同一提交事务核对运行租约、目标会话和队列容量。
    pub fn apply_to(
        self,
        state: &mut State,
    ) -> Result<Vec<DeliveryEffect>, DecisionError> {
        if !self.is_current(state) {
            return Err(DecisionError::InvalidTransition(
                "群投递候选的来源事实已改变".into(),
            ));
        }
        self.next.merge(state);
        Ok(self.effects)
    }
}
