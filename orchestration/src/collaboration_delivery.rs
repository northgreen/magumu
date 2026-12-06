//! 群投递进入原队列与历史时的原子关联，权限变化即时撤销未消费输入。
use crate::collaboration::{DeliveryBlock, DeliveryState, Origin, Principal};
use crate::coordinator::Engine;
use crate::*;
use std::collections::BTreeSet;

impl Snapshot {
    /// 处理回执绑定接收者的真实执行与投递会话，恢复沿用相同身份关系。
    pub(crate) fn validate_collaboration_acknowledgements(&self) -> Result<()> {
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
        for message in &mut self.snapshot.collaboration.messages {
            for delivery in &mut message.deliveries {
                if delivery.agent == agent
                    && delivery.session == old
                    && !matches!(
                        delivery.state,
                        DeliveryState::Processed { .. }
                    )
                {
                    delivery.state = DeliveryState::Blocked {
                        reason: DeliveryBlock::SessionChanged,
                    };
                }
            }
        }
    }

    /// 受阻投递的显式重试维持(message,agent)身份，新的输入绑定当前会话。
    pub(crate) fn collaboration_retry(
        &mut self,
        principal: &Principal,
        group: Id,
        message: Id,
        agent: Id,
    ) -> Result<serde_json::Value> {
        let current = self
            .snapshot
            .collaboration
            .require_manager(group, principal)?;
        if current.paused {
            return Err(collaboration::Failure::Paused { group }.into());
        }
        if !current
            .members
            .iter()
            .any(|member| member.agent == agent && member.effective())
        {
            return Err(collaboration::Failure::UnknownMember { agent }.into());
        }
        let owner = self.agent_of(agent)?;
        if !owner.enabled {
            return Err(Error::InvalidTransition("接收者尚未启用".into()));
        }
        let session = owner.session;
        let record = self
            .snapshot
            .collaboration
            .messages
            .iter()
            .find(|item| item.group == group && item.id == message)
            .ok_or(collaboration::Failure::UnknownMessage { message })?
            .clone();
        let delivery = record
            .deliveries
            .iter()
            .find(|delivery| delivery.agent == agent)
            .ok_or(collaboration::Failure::UnknownMember { agent })?;
        if matches!(
            delivery.state,
            DeliveryState::Inserted { .. } | DeliveryState::Processed { .. }
        ) {
            return Err(Error::InvalidTransition(
                "已插入的投递不会重复发送".into(),
            ));
        }
        let queued =
            self.snapshot.agents[&agent].queue.contains(&delivery.input)
                || self.snapshot.interjections.iter().any(|input| {
                    input.id == delivery.input
                        && !input.withdrawn
                        && !input.delivered
                });
        if queued && delivery.session == session {
            return Ok(serde_json::json!({
                "id": message, "input": delivery.input, "session": session,
            }));
        }
        if self.active_input_run(agent).is_some()
            && self
                .snapshot
                .interjections
                .iter()
                .filter(|input| {
                    input.agent == agent && !input.delivered && !input.withdrawn
                })
                .count()
                >= 128
        {
            return Err(Error::InvalidTransition("接收者待发输入已满".into()));
        }
        let content =
            crate::collaboration_engine::collaboration_content(&record)?;
        let previous = delivery.input;
        let input = self.id();
        let delivery = self
            .snapshot
            .collaboration
            .messages
            .iter_mut()
            .find(|item| item.id == message)
            .unwrap()
            .deliveries
            .iter_mut()
            .find(|delivery| delivery.agent == agent)
            .unwrap();
        delivery.session = session;
        delivery.input = input;
        delivery.state = DeliveryState::Queued;
        if let Some(turn) = self.snapshot.turns.get_mut(&previous)
            && turn.execution.attempts.is_empty()
        {
            turn.execution.state = TaskState::Cancelled;
        }
        self.snapshot
            .agents
            .get_mut(&agent)
            .unwrap()
            .queue
            .retain(|old| *old != previous);
        for old in &mut self.snapshot.interjections {
            if old.id == previous && !old.delivered {
                old.withdrawn = true;
            }
        }
        self.send_message_with_id(agent, content, record.blocks, input)?;
        self.publish(EventKind::Changed);
        Ok(
            serde_json::json!({"id": message, "input": input, "session": session}),
        )
    }

    /// 保留预先签发的输入ID；群消息和投递记录已经在同一Actor事务建立。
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

    /// 原始消息和投递标记在下一次publish前共同更新。
    pub(crate) fn collaboration_inserted(
        &mut self,
        session: Id,
        input: Id,
        ordinal: usize,
    ) {
        let mut origin = None;
        for message in &mut self.snapshot.collaboration.messages {
            if let Some(delivery) = message
                .deliveries
                .iter_mut()
                .find(|item| item.input == input && item.session == session)
            {
                delivery.state = DeliveryState::Inserted { ordinal };
                origin = Some(Origin {
                    session,
                    ordinal,
                    group: message.group,
                    message: message.id,
                });
                break;
            }
        }
        if let Some(origin) = origin
            && !self
                .snapshot
                .collaboration
                .origins
                .iter()
                .any(|old| old.session == session && old.ordinal == ordinal)
        {
            self.snapshot.collaboration.origins.push(origin);
        }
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

    /// 撤权不删除原始历史；候选投影按当前成员权限隐藏相关运行来源。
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

    /// 成员事务的取消与撤回先完成，统一由调用方发布完整候选。
    pub(crate) fn collaboration_members_changed_unpublished(
        &mut self,
        group: Id,
    ) {
        let members = self
            .snapshot
            .collaboration
            .group(group)
            .map(|group| {
                group
                    .members
                    .iter()
                    .filter(|member| member.effective())
                    .map(|member| member.agent)
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        let mut withdrawn = Vec::new();
        for message in &mut self.snapshot.collaboration.messages {
            if message.group != group {
                continue;
            }
            for delivery in &mut message.deliveries {
                if !members.contains(&delivery.agent) {
                    if matches!(delivery.state, DeliveryState::Processed { .. })
                    {
                        continue;
                    }
                    if matches!(delivery.state, DeliveryState::Queued) {
                        withdrawn.push((delivery.agent, delivery.input));
                    }
                    delivery.state = DeliveryState::Blocked {
                        reason: DeliveryBlock::Removed,
                    };
                }
            }
        }
        for (agent, input) in withdrawn {
            if let Some(turn) = self.snapshot.turns.get_mut(&input)
                && turn.execution.attempts.is_empty()
            {
                turn.execution.state = TaskState::Cancelled;
                turn.execution.revision += 1;
            }
            if let Some(owner) = self.snapshot.agents.get_mut(&agent) {
                owner.queue.retain(|queued| *queued != input);
            }
            for item in &mut self.snapshot.interjections {
                if item.id == input && !item.delivered {
                    item.withdrawn = true;
                }
            }
        }
        let revoked_runs = self
            .snapshot
            .runs
            .values()
            .filter(|run| {
                !members.contains(&run.agent)
                    && self.collaboration_cause(group, run.id).is_some()
            })
            .map(|run| run.id)
            .collect::<Vec<_>>();
        for run in revoked_runs {
            if let Some(control) = self.controls.get(&run) {
                control.cancel.cancel();
            }
        }
        let revoked_tasks = self
            .snapshot
            .collaboration
            .tasks
            .iter()
            .filter(|link| link.group == group)
            .filter_map(|link| self.snapshot.tasks.get(&link.task))
            .filter(|task| {
                task.assigned.is_some_and(|agent| !members.contains(&agent))
            })
            .map(|task| task.id)
            .collect::<Vec<_>>();
        for task in revoked_tasks {
            if let Err(error) = self.cancel_pending_tree(task, true) {
                self.snapshot
                    .notices
                    .push(format!("群撤员后任务{task}保持原终态：{error}",));
            }
        }
    }
}
