//! 结构化提及、传播预算与历史分页。
use crate::*;
use std::collections::BTreeSet;

/// 群消息的纯规则及同步状态操作。
pub trait CollaborationMessagesExt {
    /// 实时展开显式提及，按身份排序去重。
    fn recipients(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        mentions: &[Mention],
    ) -> Result<Vec<Id>, Failure>;
    /// 读取同群指定消息。
    fn message(&self, group: Id, id: Id) -> Result<&GroupMessage, Failure>;
    /// 按接受顺序分页，并实时核对成员资格。
    fn messages(
        &self,
        group: Id,
        principal: &Principal,
        after: Option<Id>,
        limit: usize,
    ) -> Result<Vec<GroupMessage>, Failure>;
    /// 预检正文、回复与接收者；附件由宿主核对。
    fn validate_post(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        blocks: &[ContentBlock],
        mentions: &[Mention],
        reply_to: Option<Id>,
    ) -> Result<Vec<Id>, Failure>;
    /// 宿主分配稳定输入身份后一次提交消息。
    fn insert_post(&mut self, message: GroupMessage) -> Result<(), Failure>;
}

impl CollaborationMessagesExt for State {
    fn recipients(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        mentions: &[Mention],
    ) -> Result<Vec<Id>, Failure> {
        let current = self.require_member(group, principal)?;
        validate_budget(&current.budget)?;
        if current.paused {
            return Err(Failure::Paused { group });
        }
        let mut agents = BTreeSet::new();
        for mention in mentions {
            match mention {
                Mention::Agent { agent } => {
                    effective_member(current, *agent)?;
                    agents.insert(*agent);
                }
                Mention::MemberGroup { name } => {
                    let subgroup = current
                        .member_groups
                        .iter()
                        .find(|item| item.name == *name)
                        .ok_or_else(|| Failure::UnknownMemberGroup {
                            name: name.clone(),
                        })?;
                    for agent in &subgroup.agents {
                        effective_member(current, *agent)?;
                        agents.insert(*agent);
                    }
                }
            }
        }
        if mentions.is_empty() {
            match principal {
                Principal::User => {
                    effective_member(current, current.coordinator)?;
                    agents.insert(current.coordinator);
                }
                Principal::Agent { .. } => {
                    for member in &current.members {
                        if current.matches_interests(member, text) {
                            agents.insert(member.agent);
                        }
                    }
                }
            }
        }
        if let Principal::Agent { agent, .. } = principal {
            agents.remove(agent);
        }
        Ok(agents.into_iter().collect())
    }

    fn message(&self, group: Id, id: Id) -> Result<&GroupMessage, Failure> {
        self.messages
            .iter()
            .find(|message| message.id == id && message.group == group)
            .ok_or(Failure::UnknownMessage { message: id })
    }

    fn messages(
        &self,
        group: Id,
        principal: &Principal,
        after: Option<Id>,
        limit: usize,
    ) -> Result<Vec<GroupMessage>, Failure> {
        let window = message_page_window(self, group, principal, after, limit)?;
        Ok(select_message_page(&window, after, limit)
            .iter()
            .cloned()
            .cloned()
            .collect())
    }

    fn validate_post(
        &self,
        group: Id,
        principal: &Principal,
        text: &str,
        blocks: &[ContentBlock],
        mentions: &[Mention],
        reply_to: Option<Id>,
    ) -> Result<Vec<Id>, Failure> {
        let recipients = self.recipients(group, principal, text, mentions)?;
        if text.len() > 1024 * 1024 || (text.is_empty() && blocks.is_empty()) {
            return Err(invalid("正文须为 1..1MiB 字节或包含附件"));
        }
        if let Some(reply) = reply_to {
            self.message(group, reply)?;
        }
        Ok(recipients)
    }

    fn insert_post(&mut self, message: GroupMessage) -> Result<(), Failure> {
        validate_insert(self, &message)?;
        self.messages.push(message);
        Ok(())
    }
}

/// Authorize and freeze at most one page plus its inclusive cursor.
pub fn message_page_window<'a>(
    state: &'a State,
    group: Id,
    principal: &Principal,
    after: Option<Id>,
    limit: usize,
) -> Result<Vec<&'a GroupMessage>, Failure> {
    state.require_member(group, principal)?;
    if !(1..=200).contains(&limit) {
        return Err(invalid("读取数量须为 1..200"));
    }
    let start = if let Some(id) = after {
        state
            .messages
            .iter()
            .position(|message| message.group == group && message.id == id)
            .ok_or(Failure::UnknownMessage { message: id })?
    } else {
        0
    };
    Ok(state.messages[start..]
        .iter()
        .filter(|message| message.group == group)
        .take(limit + usize::from(after.is_some()))
        .collect())
}

/// Select an acceptance-ordered page from an inclusive, authorized window.
pub fn select_message_page<T>(
    window: &[T],
    after: Option<Id>,
    limit: usize,
) -> &[T] {
    let start = usize::from(after.is_some()).min(window.len());
    &window[start..start + limit.min(window.len() - start)]
}

pub(crate) fn validate_insert(
    state: &State,
    message: &GroupMessage,
) -> Result<(), Failure> {
    let current = state.group(message.group)?;
    validate_budget(&current.budget)?;
    if state.messages.iter().any(|item| item.id == message.id) {
        return Err(invalid("群消息身份重复"));
    }
    let targets: BTreeSet<_> = message
        .deliveries
        .iter()
        .map(|delivery| delivery.agent)
        .collect();
    if targets.len() != message.deliveries.len() {
        return Err(invalid("群消息接收者重复"));
    }
    if message.root != message.id {
        let root = state.message(message.group, message.root)?;
        if root.root != root.id {
            return Err(invalid("传播根须指向根消息"));
        }
    }
    if let Some(reply) = message.reply_to {
        state.message(message.group, reply)?;
    }
    let used = state
        .messages
        .iter()
        .filter(|item| item.root == message.root)
        .try_fold(message.deliveries.len(), |total, item| {
            total.checked_add(item.deliveries.len())
        });
    if message.hops > current.budget.max_hops
        || used.is_none_or(|used| used > current.budget.max_deliveries)
    {
        return Err(Failure::BudgetExceeded { root: message.root });
    }
    Ok(())
}
