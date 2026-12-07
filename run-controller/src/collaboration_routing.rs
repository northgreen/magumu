//! 协调者的选择经真实运行来源和最新群修订复核后进入原消息。
use crate::collaboration::{Mention, Principal, RoutingDecision};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

pub(crate) trait CollaborationRoutingSnapshotExt {
    fn collaboration_cause(&self, group: Id, run: Id) -> Option<Id>;
}
impl CollaborationRoutingSnapshotExt for Snapshot {
    /// 当前执行和恢复共用原消息来源解析，正文无法替代来源身份。
    fn collaboration_cause(&self, group: Id, run: Id) -> Option<Id> {
        if let Some(record) = self.runs.get(&run)
            && let Some(link) = self.collaboration_task_link(record.task)
            && link.group == group
        {
            return Some(link.source);
        }
        self.collaboration
            .origins
            .iter()
            .rev()
            .find(|origin| {
                origin.group == group
                    && self
                        .sessions
                        .get(&origin.session)
                        .and_then(|session| {
                            session.messages.get(origin.ordinal)
                        })
                        .is_some_and(|message| message.run == Some(run))
            })
            .map(|origin| origin.message)
    }
}

impl Engine {
    /// 所有目标先通过队列容量与会话检查，再分配稳定投递身份。
    pub(crate) fn check_collaboration_recipients(
        &self,
        recipients: &[Id],
    ) -> Result<()> {
        for agent in recipients {
            let owner = self.agent_of(*agent)?;
            self.session_of(owner.session)?;
            if self.active_input_run(*agent).is_some() {
                let queued = self
                    .snapshot
                    .interjections
                    .iter()
                    .filter(|input| {
                        input.agent == *agent
                            && !input.delivered
                            && !input.withdrawn
                    })
                    .count();
                if queued >= 128 {
                    return Err(Error::InvalidTransition(
                        "接收者待发输入已达128条".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn collaboration_route(
        &mut self,
        source: Principal,
        group: Id,
        message: Id,
        revision: u64,
        routing_revision: u64,
        mentions: Vec<Mention>,
    ) -> Result<Value> {
        if let Principal::Agent { agent, run } = source {
            let record = self.run_of(run)?;
            if record.agent != agent
                || !self.controls.contains_key(&run)
                || self.collaboration_cause(group, run) != Some(message)
            {
                return Err(
                    collaboration::Failure::PermissionDenied { group }.into()
                );
            }
        }
        let recipients = self.snapshot.collaboration.route_recipients(
            group,
            message,
            revision,
            routing_revision,
            &mentions,
            &source,
        )?;
        self.check_collaboration_recipients(&recipients)?;
        if recipients.is_empty() {
            return Ok(json!({"id": message, "added": [],
                    "routing_revision": self.snapshot.collaboration.routes.iter()
                        .filter(|r| r.group == group && r.message == message).count()}));
        }
        let mut next_id = self.snapshot.next_id;
        let mut owners = Vec::with_capacity(recipients.len());
        for agent in &recipients {
            next_id = next_id.checked_add(1).ok_or_else(|| {
                Error::InvalidTransition("身份序列耗尽".into())
            })?;
            owners.push(self.collaboration_recipient(*agent, next_id)?);
        }
        let deliveries = magumu_collaboration::deliveries(&owners);
        let candidate = magumu_collaboration::route(
            &self.snapshot.collaboration,
            RoutingDecision {
                group,
                message,
                revision,
                routing_revision,
                recipients,
                source,
                created_ms: crate::now_ms(),
            },
            &owners,
        )
        .map_err(crate::collaboration_effects::decision_error)?;
        self.collaboration_commit(candidate, next_id)?;
        self.publish(EventKind::Changed);
        Ok(json!({"id": message, "added": deliveries,
                "routing_revision": self.snapshot.collaboration.routes.iter()
                    .filter(|r| r.group == group && r.message == message).count()}))
    }
}
