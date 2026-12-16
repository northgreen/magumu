//! 群协作规则、冻结输入与提交候选。
//!
//! 宿主持有状态并核对租约、修订以及附件，随后统一提交候选与运行事实。
mod automatic;
mod candidate;
mod delivery;
mod mailbox;
mod membership;
mod messages;
mod retirement;
mod routing;
mod tasks;
mod visibility;

pub use automatic::{AutomaticGroupExt, AutomaticStateExt};
pub use candidate::{DeliveryCandidate, DeliveryDelta};
pub use delivery::{
    DecisionError, DeliveryEffect, RecipientInput, acknowledgement,
    check_recipients, deliveries, delivery_content, inserted, members_changed,
    post, retry, route, session_changed,
};
pub use magumu_session_api::collaboration::*;
pub use magumu_session_api::{ContentBlock, Id};
pub use mailbox::{mail_context, pending_mail};
pub use membership::CollaborationStateExt;
pub use messages::{
    CollaborationMessagesExt, message_page_window, select_message_page,
};
pub use retirement::retire_agent;
pub use routing::CollaborationRoutingExt;
pub use tasks::{
    TaskDecision, TaskRequest, control_task, create_task, task_link,
};
pub use visibility::{SourceInput, cause, source_allowed};

pub(crate) fn invalid(message: &str) -> Failure {
    Failure::Invalid {
        message: message.into(),
    }
}

pub(crate) fn validate_name(name: &str) -> Result<(), Failure> {
    if !(1..=128).contains(&name.chars().count())
        || name.chars().any(char::is_control)
    {
        return Err(invalid("名称须为 1..128 个字符且无控制字符"));
    }
    Ok(())
}

pub(crate) fn validate_budget(budget: &Budget) -> Result<(), Failure> {
    if !(1..=64).contains(&budget.max_hops)
        || !(1..=4096).contains(&budget.max_deliveries)
    {
        return Err(invalid("传播预算须为 hops 1..64、deliveries 1..4096"));
    }
    Ok(())
}

pub(crate) fn effective(member: &Member) -> bool {
    member.explicit || member.automatic
}

pub(crate) fn source_agent(source: &AutomaticSource) -> Id {
    match source {
        AutomaticSource::Managed { agent }
        | AutomaticSource::Role { agent, .. } => *agent,
    }
}

pub(crate) fn effective_member(
    group: &Group,
    agent: Id,
) -> Result<&Member, Failure> {
    group
        .members
        .iter()
        .find(|member| {
            member.agent == agent
                && effective(member)
                && !group.automatic_exclusions.contains(&agent)
        })
        .ok_or(Failure::UnknownMember { agent })
}

pub(crate) fn group_mut(state: &mut State, id: Id) -> &mut Group {
    state
        .groups
        .iter_mut()
        .find(|group| group.id == id)
        .expect("完整预检已确认群组存在")
}

#[cfg(test)]
mod allocation_tests;
#[cfg(test)]
mod automatic_tests;
#[cfg(test)]
mod candidate_tests;
#[cfg(test)]
mod delta_tests;
#[cfg(test)]
mod rename_tests;
#[cfg(test)]
mod routing_tests;
#[cfg(test)]
mod tests;
