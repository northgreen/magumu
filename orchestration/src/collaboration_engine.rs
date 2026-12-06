//! Actor内的群操作；消息及稳定投递身份先共同入账，再进入原会话队列。
use crate::collaboration::{
    Action, Delivery, DeliveryState, Failure, GroupMessage, Principal,
};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

impl From<Failure> for Error {
    fn from(value: Failure) -> Self {
        Self::Collaboration(value)
    }
}

impl Engine {
    pub(crate) fn collaborate(
        &mut self,
        principal: Principal,
        action: Action,
    ) -> Result<Value> {
        match action {
            Action::Route {
                group,
                message,
                revision,
                routing_revision,
                mentions,
            } => self.collaboration_route(
                principal,
                group,
                message,
                revision,
                routing_revision,
                mentions,
            ),
            Action::SetAutomaticRoles {
                group,
                revision,
                rules,
            } => self.set_collaboration_automatic_roles(
                principal, group, revision, rules,
            ),
            Action::CreateTask {
                group,
                source,
                title,
                acceptance,
                budget,
                dependencies,
                assignee,
                reviewer,
                start,
            } => self.collaboration_create_task(
                principal,
                group,
                source,
                title,
                acceptance,
                budget,
                dependencies,
                assignee,
                reviewer,
                start,
            ),
            Action::ControlTask {
                group,
                task,
                revision,
                operation,
            } => self.collaboration_control_task(
                principal, group, task, revision, operation,
            ),
            Action::Create {
                name,
                coordinator,
                members,
                budget,
            } => {
                self.agent_of(coordinator)?;
                for member in &members {
                    self.agent_of(*member)?;
                }
                let id = self.id();
                self.snapshot.collaboration.create(
                    id,
                    name,
                    coordinator,
                    members,
                    budget,
                    &principal,
                )?;
                self.publish(EventKind::Changed);
                Ok(json!({"id": id}))
            }
            Action::UpsertMember {
                group,
                revision,
                member,
            } => self.upsert_collaboration_member(
                principal, group, revision, member,
            ),
            Action::RemoveMember {
                group,
                revision,
                agent,
            } => {
                self.snapshot
                    .collaboration
                    .remove_member(group, revision, agent, &principal)?;
                self.collaboration_members_changed(group);
                Ok(json!({"id": group}))
            }
            Action::SetMemberGroup {
                group,
                revision,
                name,
                agents,
            } => {
                self.snapshot.collaboration.set_member_group(
                    group, revision, name, agents, &principal,
                )?;
                self.publish(EventKind::Changed);
                Ok(json!({"id": group}))
            }
            Action::Pause {
                group,
                revision,
                paused,
            } => {
                self.snapshot
                    .collaboration
                    .pause(group, revision, paused, &principal)?;
                self.publish(EventKind::Changed);
                Ok(json!({"id": group}))
            }
            Action::Post {
                group,
                text,
                blocks,
                mentions,
                reply_to,
            } => {
                crate::attachments::validate_blocks(&blocks)?;
                let recipients = self.snapshot.collaboration.validate_post(
                    group, &principal, &text, &blocks, &mentions, reply_to,
                )?;
                self.collaboration_post(
                    principal, group, text, blocks, reply_to, recipients,
                )
            }
            Action::Read {
                group,
                after,
                limit,
            } => {
                let messages = self
                    .snapshot
                    .collaboration
                    .messages(group, &principal, after, limit)?;
                let tasks = self.snapshot.collaboration.tasks.iter()
                    .filter(|link| link.group == group).filter_map(|link| {
                        self.snapshot.tasks.get(&link.task)
                            .map(|task| json!({"link": link, "task": task,
                                "metadata": self.snapshot.task_metadata(task.id)}))
                    }).collect::<Vec<_>>();
                Ok(json!({"id": group,
                    "group": self.snapshot.collaboration.group(group)?,
                    "routes": self.snapshot.collaboration.routes.iter()
                        .filter(|route| route.group == group).collect::<Vec<_>>(),
                    "messages": messages, "tasks": tasks}))
            }
            Action::Acknowledge { group, message } => {
                self.collaboration_acknowledge(principal, group, message)
            }
            Action::Retry {
                group,
                message,
                agent,
            } => self.collaboration_retry(&principal, group, message, agent),
        }
    }

    fn collaboration_post(
        &mut self,
        author: Principal,
        group: Id,
        text: String,
        blocks: Vec<ContentBlock>,
        reply_to: Option<Id>,
        recipients: Vec<Id>,
    ) -> Result<Value> {
        self.check_collaboration_recipients(&recipients)?;
        let id = self.id();
        let cause = match &author {
            Principal::Agent { run, .. } => {
                self.collaboration_cause(group, *run)
            }
            Principal::User => None,
        };
        let parent =
            cause.or(reply_to).and_then(|source| {
                self.snapshot.collaboration.messages.iter().find(|message| {
                    message.id == source && message.group == group
                })
            });
        let (root, hops) = parent.map_or((id, 0), |parent| {
            (parent.root, parent.hops.saturating_add(1))
        });
        let mut deliveries = Vec::with_capacity(recipients.len());
        for agent in recipients {
            let owner = self.agent_of(agent)?;
            let session = owner.session;
            let enabled = owner.enabled;
            let input = self.id();
            deliveries.push(Delivery {
                agent,
                session,
                input,
                state: if enabled {
                    DeliveryState::Queued
                } else {
                    DeliveryState::Blocked {
                        reason: collaboration::DeliveryBlock::Disabled,
                    }
                },
            });
        }
        let message = GroupMessage {
            id,
            group,
            author,
            text,
            blocks,
            reply_to,
            root,
            hops,
            deliveries,
            created_ms: crate::now_ms(),
        };
        let content = collaboration_content(&message)?;
        self.snapshot.collaboration.insert_post(message.clone())?;
        // 第一份队列检查点已经含有全部初始投递，恢复可按input精确去重。
        for delivery in &message.deliveries {
            if matches!(delivery.state, DeliveryState::Queued) {
                self.send_message_with_id(
                    delivery.agent,
                    content.clone(),
                    message.blocks.clone(),
                    delivery.input,
                )?;
            }
        }
        self.publish(EventKind::Changed);
        Ok(json!({"id": id, "deliveries": message.deliveries}))
    }

    fn collaboration_acknowledge(
        &mut self,
        principal: Principal,
        group: Id,
        message: Id,
    ) -> Result<Value> {
        self.snapshot
            .collaboration
            .require_member(group, &principal)?;
        let Principal::Agent { agent, run } = principal else {
            return Err(Error::InvalidArguments(
                "处理回执需要实际Agent运行来源".into(),
            ));
        };
        let record = self
            .snapshot
            .collaboration
            .messages
            .iter_mut()
            .find(|record| record.id == message && record.group == group)
            .ok_or(Failure::UnknownMessage { message })?;
        let delivery = record
            .deliveries
            .iter_mut()
            .find(|delivery| delivery.agent == agent)
            .ok_or(Failure::PermissionDenied { group })?;
        if matches!(
            delivery.state,
            DeliveryState::Queued | DeliveryState::Blocked { .. }
        ) {
            return Err(Error::InvalidTransition(
                "消息尚未进入工作历史".into(),
            ));
        }
        if self.snapshot.runs.get(&run).is_none_or(|record| {
            record.agent != agent
                || self.snapshot.run_sessions.get(&run)
                    != Some(&delivery.session)
        }) {
            return Err(Error::InvalidTransition(
                "处理回执的执行来源与投递会话不一致".into(),
            ));
        }
        delivery.state = DeliveryState::Processed { run };
        self.publish(EventKind::Changed);
        Ok(json!({"id": message}))
    }
}

pub(crate) fn collaboration_content(message: &GroupMessage) -> Result<String> {
    let content = format!(
        "[group message={} group={} source={:?}]\n{}",
        message.id, message.group, message.author, message.text,
    );
    if content.len() > 2_097_152 {
        return Err(Error::InvalidArguments("群消息交付正文超过2MiB".into()));
    }
    Ok(content)
}
