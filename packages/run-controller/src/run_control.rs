//! 单写者运行控制；用户插话与 agent 邮件具有独立的交付生命周期。
use crate::coordinator::Engine;
use crate::*;

impl Engine {
    /// 普通消息只创建会话轮次；调度、授权和落盘沿现有 Actor 链执行。
    pub(crate) fn send_message(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        self.ensure_agent_available(agent)?;
        self.ensure_workspace_available(agent)?;
        if self.active_input_run(agent).is_some() {
            return self.interject_content(agent, text, blocks);
        }
        self.queue_message(agent, text, blocks)
    }

    /// 将普通消息加入调度 FIFO；终态降级走同一入口。
    pub(crate) fn queue_message(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        self.queue_message_with_id(agent, text, blocks, None)
    }

    pub(crate) fn queue_message_with_id(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
        accepted: Option<Id>,
    ) -> Result<Id> {
        self.ensure_agent_available(agent)?;
        self.ensure_workspace_available(agent)?;
        if text.trim().is_empty() && blocks.is_empty() {
            return Err(Error::InvalidArguments("消息内容为空".into()));
        }
        if text.len() > 2_097_152 {
            return Err(Error::InvalidArguments("消息超过 2MiB".into()));
        }
        crate::attachments::validate_blocks(&blocks)?;
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let session = owner.session;
        let id = accepted.unwrap_or_else(|| self.id());
        self.snapshot.turns.insert(
            id,
            ConversationTurn {
                session,
                execution: Execution {
                    id,
                    blocks,
                    title: text,
                    assigned: Some(agent),
                    state: TaskState::Queued,
                    revision: 0,
                    lease: 1,
                    attempts: vec![],
                    result: None,
                    error: None,
                    authority: None,
                    ceiling: None,
                    handoff_ceilings: Default::default(),
                },
            },
        );
        self.snapshot.agents.get_mut(&agent).unwrap().queue.push(id);
        self.publish(EventKind::Changed);
        Ok(id)
    }
    pub(crate) async fn clear_session(&mut self, agent: Id) -> Result<Id> {
        self.ensure_agent_available(agent)?;
        self.ensure_workspace_available(agent)?;
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if owner.current.is_some()
            || !owner.queue.is_empty()
            || self.snapshot.runs.values().any(|run| {
                run.agent == agent && self.controls.contains_key(&run.id)
            })
        {
            return Err(Error::InvalidTransition(
                "请等待活动 Run 排空后再清理会话".into(),
            ));
        }
        let old = owner.session;
        let workspace = owner.workspace.clone();
        let revision = owner
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::InvalidTransition("主体修订号耗尽".into()))?;
        let session = self.id();
        if let Err(error) = self
            .inherit_instructions(
                session,
                old,
                &self.client.application().cancellation(),
            )
            .await
        {
            self.discard_instructions(session).await;
            return Err(error);
        }
        for domain in self.snapshot.subagents.values().filter(|domain| {
            domain.read_only
                && domain.owner_agent == Some(agent)
                && !domain.drained
        }) {
            if let Some(control) = self.controls.get(&domain.run) {
                control.cancel.cancel();
            }
        }
        if let Some(job) = self.historians.get(&old) {
            job.cancel.cancel();
        }
        for run in self.snapshot.runs.values().filter(|run| run.agent == agent)
        {
            self.snapshot.run_sessions.entry(run.id).or_insert(old);
        }
        self.snapshot.sessions.insert(
            session,
            Session {
                id: session,
                recovery: RecoveryState {
                    project: ProjectIdentity::session_workspace(&workspace),
                    ..Default::default()
                },
                messages: vec![],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        let owner = self.snapshot.agents.get_mut(&agent).unwrap();
        owner.session = session;
        owner.revision = revision;
        let removed = self
            .snapshot
            .interjections
            .iter()
            .filter(|item| item.agent == agent && !item.delivered)
            .count();
        self.snapshot
            .interjections
            .retain(|item| item.agent != agent);
        self.snapshot.notices.push(format!(
            "会话已切换为 {session}；原文保留于 {old}，清理 {removed} 条待发插话；草稿与草稿附件保留"
        ));
        self.collaboration_session_changed(agent, old);
        self.publish(EventKind::Changed);
        self.discard_instructions(old).await;
        Ok(session)
    }

    pub(crate) fn interject(&mut self, agent: Id, text: String) -> Result<Id> {
        if self.active_input_run(agent).is_none() {
            return self.queue_message(agent, text, vec![]);
        }
        self.interject_content(agent, text, vec![])
    }
    fn interject_content(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        self.interject_with_id(agent, text, blocks, None)
    }

    pub(crate) fn interject_with_id(
        &mut self,
        agent: Id,
        text: String,
        blocks: Vec<ContentBlock>,
        accepted: Option<Id>,
    ) -> Result<Id> {
        self.ensure_agent_available(agent)?;
        self.ensure_workspace_available(agent)?;
        if (text.trim().is_empty() && blocks.is_empty())
            || text.len() > 2_097_152
        {
            return Err(Error::InvalidArguments(
                "插话需要 1..2MiB 用户正文".into(),
            ));
        }
        crate::attachments::validate_blocks(&blocks)?;
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if self
            .snapshot
            .interjections
            .iter()
            .filter(|item| {
                item.agent == agent && !item.delivered && !item.withdrawn
            })
            .count()
            >= 128
        {
            return Err(Error::InvalidTransition(
                "待发插话已达 128 条上限".into(),
            ));
        }
        let session = owner.session;
        let run = owner
            .current
            .and_then(|task| self.snapshot.execution(task)?.attempts.last())
            .copied()
            .filter(|run| {
                self.controls
                    .get(run)
                    .is_some_and(|control| !control.input_closed)
            });
        let id = accepted.unwrap_or_else(|| self.id());
        self.snapshot.interjections.push(Interjection {
            withdrawn: false,
            blocks,
            id,
            agent,
            session,
            run,
            delivered: false,
            text,
        });
        if let Some(control) = run.and_then(|run| self.controls.get_mut(&run))
            && let Some(request) = &mut control.request
        {
            request.interrupted = true;
            request.cancel.cancel();
        }
        self.publish(EventKind::Changed);
        Ok(id)
    }

    pub(crate) fn stop_current(
        &mut self,
        agent: Id,
        force: bool,
    ) -> Result<Id> {
        let task = self
            .snapshot
            .agents
            .get(&agent)
            .and_then(|a| a.current)
            .ok_or_else(|| {
                Error::InvalidTransition("agent has no active run".into())
            })?;
        if self
            .snapshot
            .tasks
            .get(&task)
            .is_some_and(|task| task.completion.is_some())
        {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::AlreadyCompleted,
            ));
        }
        let run = *self
            .snapshot
            .execution(task)
            .ok_or(Error::Cancelled)?
            .attempts
            .last()
            .ok_or(Error::Cancelled)?;
        let tools = self.stop_run_tree(run, force)?;
        self.snapshot.notices.push(format!(
            "Run {run}：{}；等待真实调用排空，插话保留",
            if force {
                "已升级取消工具"
            } else if tools {
                "温和停止，工具组收尾后停止"
            } else {
                "取消模型生成"
            }
        ));
        self.publish(EventKind::Changed);
        Ok(run)
    }

    fn stop_run_tree(&mut self, run: Id, force: bool) -> Result<bool> {
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        control.stop.cancel();
        let agent = self.run_of(run)?.agent;
        let session = self
            .snapshot
            .subject(agent)
            .ok_or(Error::Cancelled)?
            .session;
        let messages = &self.session_of(session)?.messages;
        let calls = messages
            .iter()
            .filter(|m| m.run == Some(run))
            .flat_map(|m| &m.calls);
        let tools = calls.into_iter().any(|call| {
            !messages.iter().any(|m| {
                m.run == Some(run)
                    && m.role == "tool"
                    && m.call_id.as_deref() == Some(&call.id)
            })
        });
        if force || !tools {
            control.cancel.cancel();
        }
        let interactions = self
            .snapshot
            .interactions
            .values()
            .filter(|interaction| {
                interaction.run == run
                    && interaction.answer.is_none()
                    && !interaction.expired
            })
            .map(|interaction| interaction.id)
            .collect::<Vec<_>>();
        for id in interactions {
            self.snapshot.interactions.get_mut(&id).unwrap().expired = true;
            if let Some(answer) = self.answers.remove(&id) {
                let _ = answer.send(Err(Error::Cancelled));
            }
            self.waiting_approvals.remove(&id);
        }
        let children = self
            .snapshot
            .subagents
            .values()
            .filter(|domain| {
                domain.parent_run == Some(run)
                    && self.controls.contains_key(&domain.run)
            })
            .map(|domain| domain.run)
            .collect::<Vec<_>>();
        for child in children {
            self.stop_run_tree(child, force)?;
        }
        Ok(tools)
    }

    pub(crate) fn deliver_interjections(&mut self, run: Id) -> Result<()> {
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if control.stop.is_cancelled() || control.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let session = self.snapshot.subject(execution.agent).unwrap().session;
        let state = self.snapshot.sessions.get_mut(&session).unwrap();
        let mut inserted = Vec::new();
        for item in &mut self.snapshot.interjections {
            if item.run != Some(run)
                || item.session != session
                || item.delivered
                || item.withdrawn
            {
                continue;
            }
            let mut message = Message::text("user", item.text.clone());
            message.blocks = item.blocks.clone();
            message.run = Some(run);
            message.recorded_at_ms = Some(crate::now_ms());
            state.messages.push(message);
            state.context_revision += 1;
            inserted.push((item.id, state.messages.len() - 1));
            item.delivered = true;
        }
        for (input, ordinal) in inserted {
            self.collaboration_inserted(session, input, ordinal);
        }
        Ok(())
    }
}
