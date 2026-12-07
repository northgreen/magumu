use crate::collaboration::{DeliveryState, Principal};
use crate::collaboration_effects::decision_error;
use crate::coordinator::Engine;
use crate::*;
use std::collections::BTreeSet;

pub(crate) trait CollaborationDeliverySnapshotExt {
    fn validate_collaboration_acknowledgements(&self) -> Result<()>;
}
impl CollaborationDeliverySnapshotExt for Snapshot {
    fn validate_collaboration_acknowledgements(&self) -> Result<()> {
        for message in &self.collaboration.messages {
            for delivery in &message.deliveries {
                let DeliveryState::Processed { run } = delivery.state else {
                    continue;
                };
                if self.runs.get(&run).is_none_or(|record| {
                    record.agent != delivery.agent
                        || self.run_sessions.get(&run)
                            != Some(&delivery.session)
                }) {
                    return Err(Error::Configuration(
                        "处理回执缺少对应接收者及会话的实际运行来源".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}
impl Engine {
    pub(crate) fn collaboration_session_changed(&mut self, agent: Id, old: Id) {
        let candidate = magumu_collaboration::session_changed(
            &self.snapshot.collaboration,
            agent,
            old,
        );
        self.collaboration_commit(candidate, self.snapshot.next_id)
            .expect("同步会话切换候选保持有效");
    }
    pub(crate) fn collaboration_retry(
        &mut self,
        principal: &Principal,
        group: Id,
        message: Id,
        agent: Id,
    ) -> Result<serde_json::Value> {
        let record = self
            .snapshot
            .collaboration
            .messages
            .iter()
            .find(|item| item.group == group && item.id == message)
            .ok_or(collaboration::Failure::UnknownMessage { message })?;
        let delivery = record
            .deliveries
            .iter()
            .find(|delivery| delivery.agent == agent)
            .ok_or(collaboration::Failure::UnknownMember { agent })?;
        let queued = self
            .snapshot
            .agents
            .get(&agent)
            .is_some_and(|owner| owner.queue.contains(&delivery.input))
            || self.snapshot.interjections.iter().any(|item| {
                item.id == delivery.input && !item.withdrawn && !item.delivered
            });
        let previous = delivery.input;
        let next =
            self.snapshot.next_id.checked_add(1).ok_or_else(|| {
                Error::InvalidTransition("身份序列耗尽".into())
            })?;
        let owner = self.collaboration_recipient(agent, next)?;
        let candidate = magumu_collaboration::retry(
            &self.snapshot.collaboration,
            principal,
            group,
            message,
            &owner,
            queued,
        )
        .map_err(decision_error)?;
        let unchanged = candidate.effects.is_empty();
        let input = if unchanged { previous } else { next };
        let next_id = if unchanged {
            self.snapshot.next_id
        } else {
            next
        };
        self.collaboration_commit(candidate, next_id)?;
        if !unchanged {
            self.publish(EventKind::Changed);
        }
        Ok(serde_json::json!({
            "id": message, "input": input, "session": owner.session,
        }))
    }
    pub(crate) fn send_message_with_id(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
        input: Id,
    ) -> Result<Id> {
        if self.active_input_run(agent).is_some() {
            self.interject_with_id(agent, text, blocks, Some(input))
        } else {
            self.queue_message_with_id(agent, text, blocks, Some(input))
        }
    }
    pub(crate) fn collaboration_inserted(
        &mut self,
        session: Id,
        input: Id,
        ordinal: usize,
    ) {
        let candidate = magumu_collaboration::inserted(
            &self.snapshot.collaboration,
            session,
            input,
            ordinal,
        );
        self.collaboration_commit(candidate, self.snapshot.next_id)
            .expect("同步插入来源候选保持有效");
    }
    pub(crate) fn collaboration_cause(&self, group: Id, run: Id) -> Option<Id> {
        self.snapshot.collaboration_cause(group, run)
    }
    pub(crate) fn collaboration_source_allowed(
        &self,
        agent: Id,
        session: Id,
        ordinal: usize,
    ) -> bool {
        self.snapshot
            .collaboration_source_allowed(agent, session, ordinal)
    }
    pub(crate) fn collaboration_project(
        &self,
        agent: Id,
        session: &mut Session,
    ) {
        let hidden = session
            .messages
            .iter()
            .enumerate()
            .filter_map(|(index, _)| {
                (!self.collaboration_source_allowed(agent, session.id, index))
                    .then_some(index)
            })
            .collect::<BTreeSet<_>>();
        if hidden.is_empty() {
            return;
        }
        session.summaries.clear();
        session.recovery.materialized = None;
        session.recovery.compartments.clear();
        for ordinal in hidden {
            if let Some(source) = session.recovery.sources.get(ordinal) {
                let id = source.reference.message;
                if !session.recovery.deleted_sources.contains(&id) {
                    session.recovery.deleted_sources.push(id);
                }
            }
        }
    }
    pub(crate) fn collaboration_members_changed(&mut self, group: Id) {
        self.collaboration_members_changed_unpublished(group);
        self.publish(EventKind::Changed);
    }
    pub(crate) fn collaboration_members_changed_unpublished(
        &mut self,
        group: Id,
    ) {
        let candidate = magumu_collaboration::members_changed(
            &self.snapshot.collaboration,
            group,
        );
        self.collaboration_commit(candidate, self.snapshot.next_id)
            .expect("同步成员变更候选保持有效");
    }
}
