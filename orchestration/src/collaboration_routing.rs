//! 协调者的选择经真实运行来源和最新群修订复核后进入原消息。
use crate::collaboration::{
    Delivery, DeliveryBlock, DeliveryState, Mention, Principal, RoutingDecision,
};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

impl Snapshot {
    /// 当前执行和恢复共用原消息来源解析，正文无法替代来源身份。
    pub(crate) fn collaboration_cause(&self, group: Id, run: Id) -> Option<Id> {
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
                    .filter(|route| route.group == group && route.message == message)
                    .count()}));
        }
        let original = self
            .snapshot
            .collaboration
            .messages
            .iter()
            .find(|item| item.id == message && item.group == group)
            .unwrap()
            .clone();
        let content =
            crate::collaboration_engine::collaboration_content(&original)?;
        let mut deliveries = Vec::with_capacity(recipients.len());
        for agent in &recipients {
            let owner = self.agent_of(*agent)?;
            let (session, enabled) = (owner.session, owner.enabled);
            deliveries.push(Delivery {
                agent: *agent,
                session,
                input: self.id(),
                state: if enabled {
                    DeliveryState::Queued
                } else {
                    DeliveryState::Blocked {
                        reason: DeliveryBlock::Disabled,
                    }
                },
            });
        }
        self.snapshot.collaboration.commit_route(
            RoutingDecision {
                routing_revision,
                group,
                message,
                source,
                revision,
                recipients,
                created_ms: crate::now_ms(),
            },
            deliveries.clone(),
        )?;
        // 原消息、路由事实和全部新投递先完成，首个队列检查点亦保留全量选择。
        for delivery in &deliveries {
            if matches!(delivery.state, DeliveryState::Queued) {
                self.send_message_with_id(
                    delivery.agent,
                    content.clone(),
                    original.blocks.clone(),
                    delivery.input,
                )?;
            }
        }
        self.publish(EventKind::Changed);
        Ok(json!({"id": message, "added": deliveries,
            "routing_revision": self.snapshot.collaboration.routes.iter()
                .filter(|route| route.group == group && route.message == message)
                .count()}))
    }
}
