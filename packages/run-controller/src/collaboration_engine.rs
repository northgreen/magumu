//! Actor内的群操作；消息及稳定投递身份先共同入账，再进入原会话队列。
use crate::collaboration::{Action, GroupMessage, Principal};
use crate::coordinator::Engine;
use crate::*;
use serde_json::{Value, json};

#[path = "components/collaboration_message_page.rs"]
pub(crate) mod message_page;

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
            Action::Rename {
                group,
                revision,
                name,
            } => {
                self.snapshot
                    .collaboration
                    .rename(group, revision, name, &principal)?;
                self.publish(EventKind::Changed);
                Ok(json!({"id": group,
                    "group": self.snapshot.collaboration.group(group)?}))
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
                self.collaboration_read_result(group, &messages)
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

    pub(crate) async fn collaboration_read_managed(
        &self,
        principal: &Principal,
        group: Id,
        after: Option<Id>,
        limit: usize,
    ) -> Result<Value> {
        let window = magumu_collaboration::message_page_window(
            &self.snapshot.collaboration,
            group,
            principal,
            after,
            limit,
        )?;
        let selected = message_page::select(
            &self.client.application(),
            window.iter().map(|message| message.id).collect(),
            after,
            limit,
        )
        .await?;
        let messages =
            magumu_collaboration::select_message_page(&window, after, limit);
        message_page::check_selection(&selected, messages)?;
        self.collaboration_read_result(group, messages)
    }

    fn collaboration_read_result(
        &self,
        group: Id,
        messages: &[impl serde::Serialize],
    ) -> Result<Value> {
        let state = &self.snapshot.collaboration;
        let tasks = state
            .tasks
            .iter()
            .filter(|link| link.group == group)
            .filter_map(|link| {
                self.snapshot.tasks.get(&link.task).map(|task| {
                    json!({"link": link, "task": task,
                        "metadata": self.snapshot.task_metadata(task.id)})
                })
            })
            .collect::<Vec<_>>();
        let routes = state
            .routes
            .iter()
            .filter(|route| route.group == group)
            .collect::<Vec<_>>();
        Ok(json!({"id": group, "group": state.group(group)?,
            "routes": routes, "messages": messages, "tasks": tasks}))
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
        let id =
            self.snapshot.next_id.checked_add(1).ok_or_else(|| {
                Error::InvalidTransition("身份序列耗尽".into())
            })?;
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
        let mut next_id = id;
        let mut owners = Vec::with_capacity(recipients.len());
        for agent in recipients {
            next_id = next_id.checked_add(1).ok_or_else(|| {
                Error::InvalidTransition("身份序列耗尽".into())
            })?;
            owners.push(self.collaboration_recipient(agent, next_id)?);
        }
        let deliveries = magumu_collaboration::deliveries(&owners);
        let message = GroupMessage {
            id,
            group,
            author,
            text,
            blocks,
            reply_to,
            root,
            hops,
            deliveries: deliveries.clone(),
            created_ms: crate::now_ms(),
        };
        let candidate = magumu_collaboration::post(
            &self.snapshot.collaboration,
            message,
            &owners,
        )
        .map_err(crate::collaboration_effects::decision_error)?;
        self.collaboration_commit(candidate, next_id)?;
        self.publish(EventKind::Changed);
        Ok(json!({"id": id, "deliveries": deliveries}))
    }

    fn collaboration_acknowledge(
        &mut self,
        principal: Principal,
        group: Id,
        message: Id,
    ) -> Result<Value> {
        let run = match principal {
            Principal::Agent { run, .. } => Some(run),
            Principal::User => None,
        };
        let agent = run
            .and_then(|run| self.snapshot.runs.get(&run))
            .map(|record| record.agent);
        let session = run
            .and_then(|run| self.snapshot.run_sessions.get(&run))
            .copied();
        let candidate = magumu_collaboration::acknowledgement(
            &self.snapshot.collaboration,
            &principal,
            group,
            message,
            agent,
            session,
        )
        .map_err(crate::collaboration_effects::decision_error)?;
        self.collaboration_commit(candidate, self.snapshot.next_id)?;
        self.publish(EventKind::Changed);
        Ok(json!({"id": message}))
    }
}
