//! 局部投递规则；宿主统一核对租约并提交候选效果。
use crate::candidate::Selection;
use crate::*;

/// 候选规则保留原调用错误类别，宿主负责映射调用协议。
#[derive(Clone, Debug, PartialEq)]
pub enum DecisionError {
    /// 明确的群领域失败。
    Collaboration(Failure),
    /// 参数内容缺失或超限。
    InvalidArguments(String),
    /// 当前事实禁止该状态变更。
    InvalidTransition(String),
    /// 当前主体没有该操作资格。
    PermissionDenied(String),
}
impl From<Failure> for DecisionError {
    fn from(value: Failure) -> Self {
        Self::Collaboration(value)
    }
}
impl std::fmt::Display for DecisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Collaboration(error) => error.fmt(f),
            Self::InvalidArguments(message)
            | Self::InvalidTransition(message)
            | Self::PermissionDenied(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for DecisionError {}

/// 宿主已解析的接收者当前会话和队列事实。
#[derive(Clone, Debug, PartialEq)]
pub struct RecipientInput {
    /// 接收者。
    pub agent: Id,
    /// 当前会话。
    pub session: Id,
    /// 本次预分配的稳定输入身份。
    pub input: Id,
    /// 当前启用状态。
    pub enabled: bool,
    /// 正在消费输入的运行存在。
    pub active: bool,
    /// 尚未消费、尚未撤回的插入输入数量。
    pub pending: usize,
}

/// 由运行宿主执行的显式效果。
#[derive(Clone, Debug, PartialEq)]
pub enum DeliveryEffect {
    /// 使用既定身份送入任务队列或插入输入。
    Send {
        delivery: Delivery,
        text: String,
        blocks: Vec<ContentBlock>,
    },
    /// 撤回尚未消费的输入，同时取消尚未开始的轮次。
    Withdraw { agent: Id, input: Id },
    /// 群权限改变后核对运行和子任务，撤销失去资格的运行。
    ReconcileRuns { group: Id },
}

/// 生成保持既有格式的模型可读交付正文。
pub fn delivery_content(
    message: &GroupMessage,
) -> Result<String, DecisionError> {
    let content = format!(
        "[group message={} group={} source={:?}]\n{}",
        message.id, message.group, message.author, message.text
    );
    if content.len() > 2_097_152 {
        return Err(DecisionError::InvalidArguments(
            "群消息交付正文超过2MiB".into(),
        ));
    }
    Ok(content)
}

/// 核对接收者待发容量，宿主已确认主体及会话存在。
pub fn check_recipients(
    recipients: &[RecipientInput],
) -> Result<(), DecisionError> {
    for owner in recipients {
        if owner.active && owner.pending >= 128 {
            return Err(DecisionError::InvalidTransition(
                "接收者待发输入已达128条".into(),
            ));
        }
    }
    Ok(())
}

/// 为宿主预分配的身份建立投递事实。
pub fn deliveries(recipients: &[RecipientInput]) -> Vec<Delivery> {
    recipients
        .iter()
        .map(|owner| Delivery {
            agent: owner.agent,
            session: owner.session,
            input: owner.input,
            state: if owner.enabled {
                DeliveryState::Queued
            } else {
                DeliveryState::Blocked {
                    reason: DeliveryBlock::Disabled,
                }
            },
        })
        .collect()
}

/// 预检后的消息连同全部发送效果形成一个局部候选。
pub fn post(
    state: &State,
    message: GroupMessage,
    recipients: &[RecipientInput],
) -> Result<DeliveryCandidate, DecisionError> {
    check_recipients(recipients)?;
    if message.deliveries != deliveries(recipients) {
        return Err(invalid("消息候选与接收者身份不一致").into());
    }
    let text = delivery_content(&message)?;
    crate::messages::validate_insert(state, &message)?;
    let mut candidate = DeliveryCandidate::new();
    candidate.effects =
        send_effects(&message.deliveries, text, &message.blocks);
    candidate.post(state, message);
    Ok(candidate)
}

fn send_effects(
    deliveries: &[Delivery],
    text: String,
    blocks: &[ContentBlock],
) -> Vec<DeliveryEffect> {
    deliveries
        .iter()
        .filter(|d| matches!(d.state, DeliveryState::Queued))
        .map(|delivery| DeliveryEffect::Send {
            delivery: delivery.clone(),
            text: text.clone(),
            blocks: blocks.to_vec(),
        })
        .collect()
}

/// 路由事实和全部投递形成同一候选。
pub fn route(
    state: &State,
    decision: RoutingDecision,
    recipients: &[RecipientInput],
) -> Result<DeliveryCandidate, DecisionError> {
    check_recipients(recipients)?;
    let message = state.message(decision.group, decision.message)?;
    let text = delivery_content(message)?;
    let deliveries = deliveries(recipients);
    crate::routing::validate_route(state, &decision, &deliveries)?;
    let mut candidate = DeliveryCandidate::new();
    candidate.effects = send_effects(&deliveries, text, &message.blocks);
    candidate.route(state, decision, deliveries, message.root);
    Ok(candidate)
}

/// 重试维持消息和接收者身份，已排队的相同输入返回空效果。
pub fn retry(
    state: &State,
    principal: &Principal,
    group: Id,
    message: Id,
    owner: &RecipientInput,
    queued: bool,
) -> Result<DeliveryCandidate, DecisionError> {
    let current = state.require_manager(group, principal)?;
    if current.paused {
        return Err(Failure::Paused { group }.into());
    }
    if !current
        .members
        .iter()
        .any(|m| m.agent == owner.agent && effective(m))
    {
        return Err(Failure::UnknownMember { agent: owner.agent }.into());
    }
    if !owner.enabled {
        return Err(DecisionError::InvalidTransition("接收者尚未启用".into()));
    }
    let record = state.message(group, message)?;
    let delivery = record
        .deliveries
        .iter()
        .find(|d| d.agent == owner.agent)
        .ok_or(Failure::UnknownMember { agent: owner.agent })?;
    if matches!(
        delivery.state,
        DeliveryState::Inserted { .. } | DeliveryState::Processed { .. }
    ) {
        return Err(DecisionError::InvalidTransition(
            "已插入的投递不会重复发送".into(),
        ));
    }
    let mut candidate = DeliveryCandidate::new();
    candidate.group(state, group);
    candidate.message(state, message);
    if queued && delivery.session == owner.session {
        return Ok(candidate);
    }
    if owner.input == delivery.input {
        return Err(invalid("重试投递须分配新的稳定输入身份").into());
    }
    if owner.active && owner.pending >= 128 {
        return Err(DecisionError::InvalidTransition(
            "接收者待发输入已满".into(),
        ));
    }
    let text = delivery_content(record)?;
    let replacement = Delivery {
        agent: owner.agent,
        session: owner.session,
        input: owner.input,
        state: DeliveryState::Queued,
    };
    candidate.replace(record, delivery, replacement.clone());
    candidate.effects.push(DeliveryEffect::Withdraw {
        agent: owner.agent,
        input: delivery.input,
    });
    candidate.effects.push(DeliveryEffect::Send {
        delivery: replacement,
        text,
        blocks: record.blocks.clone(),
    });
    Ok(candidate)
}

/// 会话切换阻止尚未确认处理的旧会话投递。
pub fn session_changed(state: &State, agent: Id, old: Id) -> DeliveryCandidate {
    let selection = Selection::Session {
        agent,
        session: old,
    };
    let mut candidate = DeliveryCandidate::new();
    candidate.selection(state, selection.clone());
    for message in &state.messages {
        for delivery in &message.deliveries {
            if selection.matches(state, message, delivery) {
                let mut next = delivery.clone();
                next.state = DeliveryState::Blocked {
                    reason: DeliveryBlock::SessionChanged,
                };
                candidate.replace(message, delivery, next);
            }
        }
    }
    candidate
}

/// 记录实际插入序号并按会话及序号去重来源关联。
pub fn inserted(
    state: &State,
    session: Id,
    input: Id,
    ordinal: usize,
) -> DeliveryCandidate {
    let selection = Selection::Input { session, input };
    let mut candidate = DeliveryCandidate::new();
    candidate.selection(state, selection.clone());
    for message in &state.messages {
        if let Some(delivery) = message
            .deliveries
            .iter()
            .find(|d| selection.matches(state, message, d))
        {
            let mut next = delivery.clone();
            next.state = DeliveryState::Inserted { ordinal };
            candidate.replace(message, delivery, next);
            candidate.origin(
                state,
                Origin {
                    session,
                    ordinal,
                    group: message.group,
                    message: message.id,
                },
            );
            break;
        }
    }
    candidate
}

/// 回执与宿主已解析的真实运行接收者、会话同时核对。
pub fn acknowledgement(
    state: &State,
    principal: &Principal,
    group: Id,
    message: Id,
    run_agent: Option<Id>,
    run_session: Option<Id>,
) -> Result<DeliveryCandidate, DecisionError> {
    state.require_member(group, principal)?;
    let Principal::Agent { agent, run } = principal else {
        return Err(DecisionError::InvalidArguments(
            "处理回执需要实际Agent运行来源".into(),
        ));
    };
    let record = state.message(group, message)?;
    let delivery = record
        .deliveries
        .iter()
        .find(|d| d.agent == *agent)
        .ok_or(Failure::PermissionDenied { group })?;
    if matches!(
        delivery.state,
        DeliveryState::Queued | DeliveryState::Blocked { .. }
    ) {
        return Err(DecisionError::InvalidTransition(
            "消息尚未进入工作历史".into(),
        ));
    }
    if run_agent != Some(*agent) || run_session != Some(delivery.session) {
        return Err(DecisionError::InvalidTransition(
            "处理回执的执行来源与投递会话不一致".into(),
        ));
    }
    let mut candidate = DeliveryCandidate::new();
    candidate.group(state, group);
    let mut next = delivery.clone();
    next.state = DeliveryState::Processed { run: *run };
    candidate.replace(record, delivery, next);
    Ok(candidate)
}

/// 成员改变后撤回排队输入，宿主再核对运行及子任务权限。
pub fn members_changed(state: &State, group: Id) -> DeliveryCandidate {
    let selection = Selection::Removed { group };
    let mut candidate = DeliveryCandidate::new();
    candidate.group(state, group);
    candidate.selection(state, selection.clone());
    for message in &state.messages {
        for delivery in &message.deliveries {
            if !selection.matches(state, message, delivery) {
                continue;
            }
            if matches!(delivery.state, DeliveryState::Queued) {
                candidate.effects.push(DeliveryEffect::Withdraw {
                    agent: delivery.agent,
                    input: delivery.input,
                });
            }
            let mut next = delivery.clone();
            next.state = DeliveryState::Blocked {
                reason: DeliveryBlock::Removed,
            };
            candidate.replace(message, delivery, next);
        }
    }
    candidate
        .effects
        .push(DeliveryEffect::ReconcileRuns { group });
    candidate
}
