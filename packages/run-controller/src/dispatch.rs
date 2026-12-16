//! 可信管理命令的单写者分派；更新检查 revision，交接等待旧 Run 收尾再换租约
use crate::coordinator::{Engine, Input};
use crate::*;
use std::path::PathBuf;

#[path = "dispatch/answers.rs"]
mod answers;

/// 新任务在首次发布前的完整初始状态。
///
/// 预算与附件由不同命令提供：`CreateTask` 用默认预算和空附件，
/// `CreateTaskWithContent` 补附件，`StartTask` 同时给出两者。
/// 把它们收进同一个草稿，快照就能一次写成终态再发布。
pub(crate) struct TaskDraft {
    /// 原样用户正文。
    pub(crate) title: String,
    /// 原样验收数据。
    pub(crate) acceptance: String,
    /// 可选委派父任务。
    pub(crate) parent: Option<Id>,
    /// 前置任务 ID。
    pub(crate) dependencies: Vec<Id>,
    /// 已冻结预算；`None` 表示采用受 `max_steps` 约束的默认值。
    pub(crate) budget: Option<TaskBudget>,
    /// 已通过 [`crate::attachments::validate_blocks`] 校验的附件。
    pub(crate) blocks: Vec<ContentBlock>,
}

impl Engine {
    /// 生命周期准备完成后才进入状态提交；其余命令沿同步单写者路径。
    pub(crate) async fn prepared_command(
        &mut self,
        command: Command,
    ) -> Result<Id> {
        // 旁路会直接启动模型工作，也须等待宿主完成启动准备。
        if self.startup_held
            && matches!(
                &command,
                Command::StartBtw { .. } | Command::Compress { .. }
            )
        {
            return Err(Error::InvalidTransition(
                "启动准备完成后才能开始模型执行".into(),
            ));
        }
        self.check_lifecycle_mutation(&command)?;
        let result = match command {
            Command::CreateAgent {
                name,
                role,
                model,
                workspace,
            } => {
                self.command_create_agent(name, role, model, workspace)
                    .await
            }
            Command::CreateExternalAgent {
                name,
                role,
                backend,
                workspace,
            } => {
                self.command_create_external_agent(
                    name, role, backend, workspace,
                )
                .await
            }
            Command::CreateIndependentAgent(request) => {
                self.create_independent_agent(request, None).await
            }
            Command::SetAgentEnabled {
                agent,
                enabled: true,
            } => self.command_enable_agent(agent).await,
            Command::ClearSession { agent } => self.clear_session(agent).await,
            Command::RetryAgentWorkspace { agent } => {
                self.retry_agent_workspace(agent).await
            }
            Command::StartBtw { agent, text } => {
                self.start_btw(agent, text).await
            }
            command => self.command(command),
        };
        let cleanup = self.drain_instruction_releases().await;
        result.and_then(|id| cleanup.map(|()| id))
    }
    /// Flush只失效派生缓存；不撤销pending操作，也不重新执行任何模型或工具。
    fn flush_context(&mut self, agent: Id) -> Result<Id> {
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if owner.current.is_some() {
            return Err(Error::InvalidTransition(
                "只能在agent空闲时刷新上下文".into(),
            ));
        }
        let session = owner.session;
        let state = self.snapshot.sessions.get_mut(&session).unwrap();
        let revision =
            state.context_revision.checked_add(1).ok_or_else(|| {
                Error::InvalidTransition("上下文修订号耗尽".into())
            })?;
        if let Some(job) = self.historians.get(&session) {
            job.cancel.cancel();
        }
        state.recovery.materialized = None;
        state.recovery.stats.rebuild_reason = "explicit_flush_requested".into();
        state.context_revision = revision;
        self.publish(EventKind::Changed);
        Ok(agent)
    }
    /// 子任务的工具上限不超过父任务执行者当前解析出的工具集。
    ///
    /// 父任务自身已有上限时继续求交，委派因此只能收窄不能放宽。
    fn inherited_authority(
        &self,
        parent: Id,
        owner: Id,
    ) -> Result<Vec<String>> {
        let agent = self.agent_of(owner)?;
        let role = self.role_of(&agent.role)?;
        let inherited = self
            .snapshot
            .execution(parent)
            .ok_or(Error::Cancelled)?
            .authority
            .as_ref();
        Ok(self
            .capabilities
            .resolve(role)
            .map(|selection| selection.names())
            .unwrap_or_default()
            .iter()
            .filter(|name| inherited.is_none_or(|v| v.contains(name)))
            .cloned()
            .collect())
    }

    /// 委派时冻结父任务执行者的角色能力，作为子任务的权限天花板。
    ///
    /// 能力声明被清空、工具名展开为具体集合，后续提权无法绕过这里。
    fn inherited_ceiling(&self, parent: Id, owner: Id) -> Result<Role> {
        let agent = self.agent_of(owner)?;
        let mut role = self.role_of(&agent.role)?.clone();
        role.tools = self
            .capabilities
            .resolve(&role)
            .map(|selection| selection.names())
            .unwrap_or_default();
        role.capabilities.clear();
        if let Some(parent) = &self
            .snapshot
            .execution(parent)
            .ok_or(Error::Cancelled)?
            .ceiling
        {
            role.write &= parent.write;
            role.execute &= parent.execute;
            role.manage &= parent.manage;
        }
        Ok(role)
    }

    /// 把草稿写入快照并返回新任务 ID，**不发布**任何事件。
    ///
    /// 调用方须在任务完全就绪后发布唯一一次 `Changed`。
    /// [`Engine::publish`] 登记结构事件及检查点序号，事务尾部由persist
    /// 冻结完整状态并等待日志确认。发布之前须将预算、归属和附件
    /// 全部落位，使同一检查点中的任务状态与事件含义一致。
    pub(crate) fn insert_task(&mut self, draft: TaskDraft) -> Result<Id> {
        let TaskDraft {
            title,
            acceptance,
            parent,
            dependencies,
            budget,
            blocks,
        } = draft;
        if title.trim().is_empty()
            || dependencies
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != dependencies.len()
            || parent.is_some_and(|p| !self.snapshot.tasks.contains_key(&p))
            || dependencies
                .iter()
                .any(|id| !self.snapshot.tasks.contains_key(id))
        {
            return Err(Error::Configuration(
                "invalid task title/parent/dependency".into(),
            ));
        }
        let budget = match budget {
            Some(budget) => budget,
            None => TaskBudget::default().freeze(self.config.max_steps)?,
        };
        let delegated = parent.and_then(|p| {
            let task = self.snapshot.tasks.get(&p)?;
            task.assigned.map(|agent| (p, agent))
        });
        let authority = delegated
            .map(|(p, a)| self.inherited_authority(p, a))
            .transpose()?;
        let ceiling = delegated
            .map(|(p, a)| self.inherited_ceiling(p, a))
            .transpose()?;
        let id = self.id();
        self.snapshot.tasks.insert(
            id,
            Task {
                budget,
                usage: TaskUsage::default(),
                completion: None,
                acceptance,
                parent,
                dependencies,
                execution: Execution {
                    blocks,
                    id,
                    title,
                    assigned: None,
                    state: TaskState::Unassigned,
                    revision: 0,
                    lease: 0,
                    attempts: vec![],
                    result: None,
                    error: None,
                    authority,
                    ceiling,
                    handoff_ceilings: Default::default(),
                },
            },
        );
        self.snapshot
            .task_metadata
            .insert(id, TaskMetadata::default());
        Ok(id)
    }

    /// 从真实 Run 创建委派任务，并在首次发布前冻结来源与权限上限。
    pub(crate) fn insert_delegated_task(
        &mut self,
        run: Id,
        title: String,
        acceptance: String,
    ) -> Result<Id> {
        let source = self.run_of(run)?;
        let (execution, creator) = (source.task, source.agent);
        let authority = self.inherited_authority(execution, creator)?;
        let ceiling = self.inherited_ceiling(execution, creator)?;
        let id = self.insert_task(TaskDraft {
            title,
            acceptance,
            parent: self
                .snapshot
                .tasks
                .contains_key(&execution)
                .then_some(execution),
            dependencies: vec![],
            budget: None,
            blocks: vec![],
        })?;
        let task = self.snapshot.tasks.get_mut(&id).unwrap();
        task.authority = Some(authority);
        task.ceiling = Some(ceiling);
        let metadata = self.snapshot.task_metadata.get_mut(&id).unwrap();
        metadata.creator = Some(creator);
        metadata.delegated_from = Some(run);
        Ok(id)
    }

    /// 可信管理命令的唯一分派入口。
    ///
    /// 这里只保留内部任务保护和领域转交；各领域处理器继续执行原有
    /// 的校验、状态修改与发布顺序。
    pub(crate) fn command(&mut self, command: Command) -> Result<Id> {
        self.check_lifecycle_mutation(&command)?;
        let global_task = match &command {
            Command::Assign { task, .. }
            | Command::Pause { task, .. }
            | Command::Resume { task, .. }
            | Command::Handoff { task, .. }
            | Command::Accept { task, .. }
            | Command::Rework { task, .. } => Some(*task),
            _ => None,
        };
        if global_task.is_some_and(|task| {
            self.snapshot
                .subagents
                .values()
                .any(|domain| domain.task == task)
        }) {
            return Err(Error::InvalidTransition(
                "内部任务由父 Run 管理，禁止全局重调度或重放".into(),
            ));
        }
        match command {
            Command::CreateIndependentAgent(_)
            | Command::RetryAgentWorkspace { .. } => {
                Err(Error::Protocol("Agent操作需要异步指令准备".into()))
            }
            Command::Collaborate(action) => {
                let value = self.collaborate(
                    crate::collaboration::Principal::User,
                    action,
                )?;
                value["id"].as_u64().ok_or_else(|| {
                    Error::Protocol("群操作缺少稳定结果身份".into())
                })
            }
            command @ (Command::AssignTask { .. }
            | Command::StartAssignedTask { .. }
            | Command::SetTaskDependencies { .. }
            | Command::SplitTask { .. }
            | Command::StopTask { .. }) => self.task_command(command),
            Command::SendMessage {
                agent,
                text,
                blocks,
            } => self.send_message(agent, text, blocks),
            Command::ClearSession { .. } => {
                Err(Error::Protocol("会话切换需要异步指令准备".into()))
            }
            Command::Interject { agent, text } => self.interject(agent, text),
            Command::WithdrawInput { agent, id } => {
                self.withdraw_input(agent, id)
            }
            Command::StartBtw { .. } => {
                Err(Error::Protocol("btw创建需要异步指令准备".into()))
            }
            Command::CloseBtw { run } => self.close_btw(run),
            Command::UpdateInput {
                agent,
                id,
                text,
                blocks,
            } => self.update_input(agent, id, text, blocks),
            Command::StopCurrent { agent, force } => {
                self.stop_current(agent, force)
            }
            Command::SetThinking { agent, thinking } => {
                self.set_thinking(agent, thinking)
            }
            Command::SetYolo { scope, enabled } => {
                self.set_yolo(scope, enabled)
            }
            Command::ReplacePermissions { scope, rules } => {
                self.replace_permissions(scope, rules)
            }
            Command::AddApprovalRule {
                scope,
                tool,
                pattern,
            } => self.add_approval_rule(scope, tool, pattern),
            Command::RemoveApprovalRule { scope, id } => {
                self.remove_approval_rule(scope, Some(id))
            }
            Command::ClearApprovalRules { scope } => {
                self.remove_approval_rule(scope, None)
            }
            Command::FlushContext { agent } => self.flush_context(agent),
            Command::Answer {
                interaction,
                answer,
            } => self.answer(interaction, answer),
            Command::CreateWorkspace { .. } => self.command_create_workspace(),
            Command::LoadLua(_) => self.command_load_lua(),
            Command::UnloadTool { name } => self.command_unload_tool(name),
            Command::Send {
                from,
                to,
                task,
                reply_to,
                text,
            } => self.command_send(from, to, task, reply_to, text),
            command @ (Command::StartTask { .. }
            | Command::CreateTask { .. }
            | Command::CreateTaskWithContent { .. }
            | Command::Assign { .. }
            | Command::Pause { .. }
            | Command::Resume { .. }
            | Command::Cancel { .. }
            | Command::Handoff { .. }
            | Command::Accept { .. }
            | Command::Rework { .. }) => self.command_task(command),
            command @ (Command::CreateAgent { .. }
            | Command::CreateExternalAgent { .. }
            | Command::ChangeModel { .. }
            | Command::SetSupervisor { .. }
            | Command::SetAgentEnabled { .. }
            | Command::RestartAgent { .. }
            | Command::DestroyAgent { .. }
            | Command::CancelCurrent { .. }) => self.command_agent(command),
            command @ (Command::UpdateRolePrompt { .. }
            | Command::UpdateRole(_)) => self.command_role(command),
            command @ (Command::ApproveCapability { .. }
            | Command::RevokeCapability { .. }
            | Command::SetDefaultModel(_)
            | Command::RegisterProvider(_)) => self.command_registry(command),
            command @ (Command::RebuildContext { .. }
            | Command::Compress { .. }) => self.command_context(command),
        }
    }

    /// 任务命令的子分派入口。
    ///
    /// 顶层入口只按领域转交，这里再把字段拆给具体任务命令；各命令
    /// 保持原有的校验、状态修改与发布顺序。
    fn command_task(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::StartTask {
                agent,
                title,
                acceptance,
                budget,
                blocks,
            } => self
                .command_start_task(agent, title, acceptance, budget, blocks),
            Command::CreateTaskWithContent {
                title,
                acceptance,
                parent,
                dependencies,
                blocks,
            } => self.command_create_task_with_content(
                title,
                acceptance,
                parent,
                dependencies,
                blocks,
            ),
            Command::CreateTask {
                title,
                acceptance,
                parent,
                dependencies,
            } => self.command_create_task(
                title,
                acceptance,
                parent,
                dependencies,
            ),
            Command::Assign {
                task,
                agent,
                revision,
            } => self.command_assign(task, agent, revision),
            Command::Pause { task, revision } => {
                self.command_pause(task, revision)
            }
            Command::Resume { task, revision } => {
                self.command_resume(task, revision)
            }
            Command::Cancel {
                task,
                revision,
                cascade,
            } => self.command_cancel(task, revision, cascade),
            Command::Handoff {
                task,
                agent,
                revision,
            } => self.command_handoff(task, agent, revision),
            Command::Accept { task, revision } => {
                self.command_accept(task, revision)
            }
            Command::Rework {
                task,
                revision,
                instruction,
            } => self.command_rework(task, revision, instruction),
            _ => unreachable!("任务命令只经任务分派进入"),
        }
    }

    /// 在当前 Agent 创建并分配显式任务。
    ///
    /// 预算在接受边缘冻结，附件、模型和任务记录都校验成功后才发布。
    fn command_start_task(
        &mut self,
        agent: Id,
        title: String,
        acceptance: String,
        budget: TaskBudget,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        self.ensure_workspace_available(agent)?;
        let budget = budget.freeze(self.config.max_steps)?;
        if !self.snapshot.agents.contains_key(&agent) {
            return Err(Error::Unknown("agent".into()));
        }
        crate::attachments::validate_blocks(&blocks)?;
        self.resolve_agent_model(agent)?;
        self.task_model_ready(agent, None)?;
        let task = self.insert_task(TaskDraft {
            title,
            acceptance,
            parent: None,
            dependencies: vec![],
            budget: Some(budget),
            blocks,
        })?;
        self.assign(task, agent);
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 创建带类型化附件的任务。
    ///
    /// 附件先经统一校验，任务记录完整写入后才发布一次变更。
    fn command_create_task_with_content(
        &mut self,
        title: String,
        acceptance: String,
        parent: Option<Id>,
        dependencies: Vec<Id>,
        blocks: Vec<ContentBlock>,
    ) -> Result<Id> {
        crate::attachments::validate_blocks(&blocks)?;
        let id = self.insert_task(TaskDraft {
            title,
            acceptance,
            parent,
            dependencies,
            budget: None,
            blocks,
        })?;
        self.publish(EventKind::Changed);
        Ok(id)
    }

    /// 创建不含附件的显式任务。
    ///
    /// 任务草稿只经 [`Engine::insert_task`] 写入，成功后再发布变更。
    fn command_create_task(
        &mut self,
        title: String,
        acceptance: String,
        parent: Option<Id>,
        dependencies: Vec<Id>,
    ) -> Result<Id> {
        let id = self.insert_task(TaskDraft {
            title,
            acceptance,
            parent,
            dependencies,
            budget: None,
            blocks: vec![],
        })?;
        self.publish(EventKind::Changed);
        Ok(id)
    }

    /// 按修订把任务分配给 Agent。
    ///
    /// 只有未分配、阻塞或暂停的任务可以重新归属，校验顺序不变。
    fn command_assign(
        &mut self,
        task: Id,
        agent: Id,
        revision: u64,
    ) -> Result<Id> {
        let task_state = &self.check_revision(task, revision)?.state;
        if !matches!(
            task_state,
            TaskState::Unassigned | TaskState::Blocked | TaskState::Paused
        ) {
            return Err(Error::InvalidTransition(
                "task is already owned; use handoff".into(),
            ));
        }
        self.check_agent(agent, task)?;
        self.assign(task, agent);
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 请求暂停任务并排空当前 Run。
    ///
    /// 运行中的任务先写入暂停标记并请求取消，再进入 Pausing；排队
    /// 或阻塞的任务直接标记暂停。
    fn command_pause(&mut self, task: Id, revision: u64) -> Result<Id> {
        let t = self.check_revision(task, revision)?;
        if t.completion.is_some() {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::AlreadyCompleted,
            ));
        }
        if matches!(t.state, TaskState::Running | TaskState::AwaitingInput) {
            let run = *t.attempts.last().unwrap();
            if let Some(control) = self.controls.get_mut(&run) {
                control.pause = true;
                control.cancel.cancel();
            }
            self.snapshot.tasks.get_mut(&task).unwrap().state =
                TaskState::Pausing;
        } else if matches!(t.state, TaskState::Queued | TaskState::Blocked) {
            self.snapshot.tasks.get_mut(&task).unwrap().state =
                TaskState::Paused;
        } else {
            return Err(Error::InvalidTransition("cannot pause".into()));
        }
        self.snapshot.tasks.get_mut(&task).unwrap().revision += 1;
        self.snapshot.task_metadata.entry(task).or_default().paused = true;
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 将暂停任务重新排队。
    ///
    /// 任务必须处于暂停态且有执行者，归属检查仍走统一入口。
    fn command_resume(&mut self, task: Id, revision: u64) -> Result<Id> {
        let t = self.check_revision(task, revision)?;
        if t.state != TaskState::Paused {
            return Err(Error::InvalidTransition("task not paused".into()));
        }
        let agent = t
            .assigned
            .ok_or_else(|| Error::InvalidTransition("unassigned".into()))?;
        self.check_agent(agent, task)?;
        self.snapshot.task_metadata.entry(task).or_default().paused = false;
        self.assign(task, agent);
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 取消任务，可按命令要求级联其子任务。
    ///
    /// 修订号先经校验，取消本身由既有取消路径处理。
    fn command_cancel(
        &mut self,
        task: Id,
        revision: u64,
        cascade: bool,
    ) -> Result<Id> {
        self.check_revision(task, revision)?;
        self.cancel(task, cascade)?;
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 把任务移交给新的 Agent。
    ///
    /// 存在受控 Run 时只登记交接并请求取消旧 Run；否则立即重新
    /// 分配。终态和待验收任务拒绝移交。
    fn command_handoff(
        &mut self,
        task: Id,
        agent: Id,
        revision: u64,
    ) -> Result<Id> {
        let t = self.check_revision(task, revision)?;
        if t.state.terminal() || t.state == TaskState::AwaitingReview {
            return Err(Error::InvalidTransition(
                "cannot handoff terminal task".into(),
            ));
        }
        self.check_agent(agent, task)?;
        if let Some(run) = self
            .task_of(task)?
            .attempts
            .last()
            .copied()
            .filter(|r| self.controls.contains_key(r))
        {
            let control =
                self.controls.get_mut(&run).ok_or(Error::Cancelled)?;
            control.handoff = Some(agent);
            control.cancel.cancel();
            let t =
                self.snapshot.tasks.get_mut(&task).ok_or(Error::Cancelled)?;
            t.state = TaskState::Cancelling;
            t.revision += 1;
        } else {
            self.assign(task, agent);
        }
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 验收待人工检查的任务。
    ///
    /// 只有 AwaitingReview 状态可验收，成功后任务进入 Completed。
    fn command_accept(&mut self, task: Id, revision: u64) -> Result<Id> {
        if self.check_revision(task, revision)?.state
            != TaskState::AwaitingReview
        {
            return Err(Error::InvalidTransition(
                "task not awaiting review".into(),
            ));
        }
        let t = self.snapshot.tasks.get_mut(&task).ok_or(Error::Cancelled)?;
        t.state = TaskState::Completed;
        t.revision += 1;
        self.record_manual_review(task, true, "可信用户验收".into());
        self.invalidate_task_review(task);
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 对待验收、失败或中断的任务追加返工要求并重新调度。
    ///
    /// 返工正文只追加到任务标题，不作为系统权限授予。
    fn command_rework(
        &mut self,
        task: Id,
        revision: u64,
        instruction: String,
    ) -> Result<Id> {
        let t = self.check_revision(task, revision)?;
        if !matches!(
            t.state,
            TaskState::AwaitingReview
                | TaskState::Failed
                | TaskState::Interrupted
        ) {
            return Err(Error::InvalidTransition("cannot rework".into()));
        }
        let agent = t
            .assigned
            .ok_or_else(|| Error::InvalidTransition("unassigned".into()))?;
        self.check_agent(agent, task)?;
        self.record_manual_review(task, false, instruction.clone());
        self.snapshot
            .tasks
            .get_mut(&task)
            .unwrap()
            .title
            .push_str(&format!("\nRework: {instruction}"));
        self.assign(task, agent);
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// Agent 命令的子分派入口。
    ///
    /// 顶层入口只按领域转交，这里再把字段拆给具体 Agent 命令；各命令
    /// 保持原有的校验、状态修改与发布顺序。
    fn command_agent(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::SetSupervisor { agent, enabled } => {
                self.command_set_supervisor(agent, enabled)
            }
            Command::CreateAgent { .. }
            | Command::CreateExternalAgent { .. } => {
                Err(Error::Protocol("Agent创建需要异步指令准备".into()))
            }
            Command::SetAgentEnabled { .. } => {
                Err(Error::Protocol("Agent启停须经异步装配流程".into()))
            }
            Command::RestartAgent { .. } | Command::DestroyAgent { .. } => {
                Err(Error::Protocol("关闭操作须经Actor排空流程".into()))
            }
            Command::ChangeModel { agent, model } => {
                self.command_change_model(agent, model)
            }
            Command::CancelCurrent { agent } => {
                self.command_cancel_current(agent)
            }
            _ => unreachable!("Agent命令只经Agent分派进入"),
        }
    }

    /// 标记或取消 Agent 的全局主管身份。
    ///
    /// 只接受已登记 Agent；先移除旧标记再按需追加，最后发布变更。
    fn command_set_supervisor(
        &mut self,
        agent: Id,
        enabled: bool,
    ) -> Result<Id> {
        if !self.snapshot.agents.contains_key(&agent) {
            return Err(Error::Unknown("agent".into()));
        }
        self.snapshot.supervisors.retain(|id| *id != agent);
        if enabled {
            self.snapshot.supervisors.push(agent);
        }
        self.publish(EventKind::Changed);
        Ok(agent)
    }

    /// 创建新的 Agent、会话和可选模型选择记录。
    ///
    /// 角色、名称、工作区和模型都校验完成后再写入快照并发布。
    pub(crate) async fn command_create_agent(
        &mut self,
        name: String,
        role: String,
        model: String,
        workspace: PathBuf,
    ) -> Result<Id> {
        let cancel = self.client.application().cancellation();
        self.command_create_agent_with_cancel(
            name, role, model, workspace, cancel,
        )
        .await
    }

    pub(crate) async fn command_create_agent_with_cancel(
        &mut self,
        name: String,
        role: String,
        model: String,
        workspace: PathBuf,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Id> {
        if !self.snapshot.roles.contains_key(&role)
            || name.trim().is_empty()
            || name.chars().any(char::is_control)
        {
            return Err(Error::Configuration(
                "unknown role or invalid agent name".into(),
            ));
        }
        let workspace = crate::workspace::agent_workspace_root(&workspace)?;
        let choice = self.select_model(Some(&model));
        let model = match &choice {
            Ok(choice) => choice.resolved.clone(),
            Err(Error::NoAvailableModel) => String::new(),
            Err(error) => return Err(error.clone()),
        };
        let session = self.id();
        if let Err(error) =
            self.freeze_instructions(session, &workspace, &cancel).await
        {
            self.discard_instructions(session).await;
            return Err(error);
        }
        let id = self.id();
        let graph =
            crate::components::automatic_compression::AgentCompression::mount(
                &self.client.application(),
                id,
                self.config.mounts_automatic_compression(&name),
            )
            .await;
        let graph = match graph {
            Ok(graph) => graph,
            Err(error) => {
                self.discard_instructions(session).await;
                return Err(error);
            }
        };
        if cancel.is_cancelled() {
            self.discard_instructions(session).await;
            graph.close().await?;
            return Err(Error::Cancelled);
        }
        let notices = self.snapshot.notices.len();
        if let Ok(choice) = choice {
            self.record_model_choice(id, choice);
        }
        self.snapshot.sessions.insert(
            session,
            Session {
                recovery: RecoveryState {
                    project: ProjectIdentity::session_workspace(&workspace),
                    ..Default::default()
                },
                id: session,
                messages: vec![],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        self.snapshot.agents.insert(
            id,
            Agent {
                backend: None,
                id,
                name,
                role,
                model,
                workspace,
                session,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        if let Err(error) = self.sync_collaboration_automatic() {
            self.snapshot.agents.remove(&id);
            self.snapshot.sessions.remove(&session);
            self.snapshot.model_selections.remove(&id);
            self.snapshot.notices.truncate(notices);
            self.discard_instructions(session).await;
            graph.close().await?;
            return Err(error);
        }
        self.agent_compression.insert(id, graph);
        self.publish(EventKind::Changed);
        Ok(id)
    }

    /// 创建由外部执行提供者驱动的 Agent。
    ///
    /// 先确认执行组件已装配，再复用普通创建分支并清空模型绑定。
    async fn command_create_external_agent(
        &mut self,
        name: String,
        role: String,
        backend: String,
        workspace: PathBuf,
    ) -> Result<Id> {
        if backend.is_empty() || backend.len() > 128 {
            return Err(Error::Configuration("外部执行提供者键无效".into()));
        }
        self.client
            .application()
            .interfaces()
            .describe(crate::components::execution::INTERFACE)
            .map_err(|_| Error::Configuration("外部执行组件尚未装配".into()))?;
        let id = self
            .command_create_agent(name, role, String::new(), workspace)
            .await?;
        let agent = self.snapshot.agents.get_mut(&id).unwrap();
        agent.backend = Some(backend);
        agent.model.clear();
        self.publish(EventKind::Changed);
        Ok(id)
    }

    async fn command_enable_agent(&mut self, agent: Id) -> Result<Id> {
        self.ensure_workspace_available(agent)?;
        let enabled = self
            .config
            .mounts_automatic_compression(&self.snapshot.agents[&agent].name);
        let graph =
            self.agent_compression.get_mut(&agent).ok_or_else(|| {
                Error::Protocol(format!("Agent {agent} 缺少组件所有者"))
            })?;
        graph.set_enabled(enabled).await?;
        let a = self.snapshot.agents.get_mut(&agent).unwrap();
        a.enabled = true;
        a.revision += 1;
        self.publish(EventKind::Changed);
        Ok(agent)
    }

    /// 切换 Agent 的模型绑定。
    ///
    /// 普通 Agent 可在 Run 中重复确认相同的解析模型，选择记录始终写入。
    /// 实际模型变化须等待 Run 结束，成功切换才递增修订号。
    fn command_change_model(&mut self, agent: Id, model: String) -> Result<Id> {
        if self
            .snapshot
            .agents
            .get(&agent)
            .is_some_and(|agent| agent.backend.is_some())
        {
            return Err(Error::InvalidTransition(
                "外部Agent模型属于其ACP会话".into(),
            ));
        }
        let choice = self.select_model(Some(&model))?;
        let a = self
            .snapshot
            .agents
            .get_mut(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if a.model != choice.resolved {
            if a.current.is_some() {
                return Err(Error::InvalidTransition(
                    "切换模型须等待当前Run结束".into(),
                ));
            }
            a.model = choice.resolved.clone();
            a.revision += 1;
        }
        self.record_model_choice(agent, choice);
        self.publish(EventKind::Changed);
        Ok(agent)
    }

    /// 请求取消 Agent 当前 Run。
    ///
    /// 命令只登记取消并发布变更，Run 的真实结束仍由后续事件确认。
    fn command_cancel_current(&mut self, agent: Id) -> Result<Id> {
        let task = self
            .snapshot
            .agents
            .get(&agent)
            .and_then(|a| a.current)
            .ok_or_else(|| {
                Error::InvalidTransition("agent has no active run".into())
            })?;
        self.cancel(task, false)?;
        self.publish(EventKind::Changed);
        Ok(task)
    }

    /// 实时角色与角色提示词更新命令。
    ///
    /// 提示词更新先比较完整角色并检查大小上限，角色更新先校验名称
    /// 与已解析正文，之后才进入既有更新路径。
    fn command_role(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::UpdateRolePrompt {
                role,
                expected,
                prompt,
            } => {
                let current =
                    self.snapshot.roles.get(&role).ok_or_else(|| {
                        Error::Unknown(format!("role:{role}"))
                    })?;
                if expected.name != role || current != &expected {
                    return Err(Error::InvalidTransition(
                        "角色提示词修订冲突，原值保留".into(),
                    ));
                }
                if prompt.len() > 2 * 1024 * 1024 {
                    return Err(Error::InvalidArguments(
                        "角色提示词超过2MiB".into(),
                    ));
                }
                self.update_role_prompt(&role, prompt)
            }
            Command::UpdateRole(role) => {
                role.validate()?;
                if role.system_prompt.trim().is_empty() {
                    return Err(Error::Configuration(
                        "resolve prompt file before role update".into(),
                    ));
                }
                self.update_inherited_role(role)
            }
            _ => unreachable!("角色命令只经角色分派进入"),
        }
    }

    /// 能力、Provider 与默认模型的登记命令。
    ///
    /// 能力批准成功后才写入授权快照；Provider 注册先核对声明与
    /// 已装配接口，再刷新模型客户端和提示词层。
    fn command_registry(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::ApproveCapability { name, revision } => {
                let grant = self.capabilities.grant(&name, revision)?;
                self.capabilities.approve(&name, revision)?;
                self.snapshot
                    .capability_grants
                    .retain(|old| old.definition.name != name);
                self.snapshot.capability_grants.push(grant);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::RevokeCapability { name } => {
                self.capabilities.revoke(&name)?;
                self.snapshot
                    .capability_grants
                    .retain(|old| old.definition.name != name);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::SetDefaultModel(model) => {
                crate::model_catalog::split_reference(&model)?;
                self.snapshot.default_model = Some(model);
                self.snapshot.default_model_source = "runtime".into();
                self.publish(EventKind::Changed);
                Ok(0)
            }
            Command::RegisterProvider(provider) => {
                let provider: Box<ProviderConfig> =
                    Box::new((*provider).into());
                let provider = *provider;
                provider.validate()?;
                if self
                    .config
                    .providers
                    .iter()
                    .any(|known| known.name == provider.name)
                {
                    return Err(Error::Configuration(
                        "Provider已存在；不允许隐式覆盖运行中的配置".into(),
                    ));
                }
                for model in provider.models.iter().filter(|_| {
                    crate::components::providers::readiness(&provider)
                        == crate::components::providers::Readiness::Ready
                }) {
                    let alias = provider.model_id(model);
                    // 受管服务先发布，目录刷新可先于此管理命令观察到该别名。
                    // 已发布客户端不是重复Provider；连接配置由上方Provider身份核对。
                    self.client
                        .application()
                        .interfaces()
                        .describe(&crate::components::model::interface(&alias))
                        .map_err(|_| {
                            Error::Configuration("Provider尚未装配".into())
                        })?;
                }
                for model in &provider.models {
                    let alias = provider.model_id(model);
                    self.models.insert(
                        alias.clone(),
                        crate::components::model::client(
                            self.client.application().clone(),
                            &alias,
                        ),
                    );
                }
                self.config.providers.push(provider);
                // 新目标在显式注册边界冻结模型层，普通请求只读取已发布值。
                self.model_prompts =
                    crate::runtime_prompt::model_layers(&self.config);
                self.publish(EventKind::Changed);
                Ok(0)
            }
            _ => unreachable!("登记命令只经登记分派进入"),
        }
    }

    /// 上下文重建与 Historian 启动命令。
    ///
    /// 重建取消在途 Historian 并重置派生投影；压缩只启动后台任务，
    /// 不在命令内等待生成结果。
    fn command_context(&mut self, command: Command) -> Result<Id> {
        match command {
            Command::RebuildContext { agent } => {
                let a = self
                    .snapshot
                    .agents
                    .get(&agent)
                    .ok_or_else(|| Error::Unknown("agent".into()))?;
                if a.current.is_some() {
                    return Err(Error::InvalidTransition(
                        "rebuild context at an idle boundary".into(),
                    ));
                }
                let s = self.snapshot.sessions.get_mut(&a.session).unwrap();
                if let Some(job) = self.historians.get(&a.session) {
                    job.cancel.cancel();
                }
                for summary in &mut s.summaries {
                    summary.active = false;
                }
                s.recovery.reset_projection();
                s.context_revision += 1;
                self.publish(EventKind::Changed);
                Ok(agent)
            }
            Command::Compress { agent } => {
                self.ensure_agent_available(agent)?;
                self.ensure_workspace_available(agent)?;
                let a = self
                    .snapshot
                    .agents
                    .get(&agent)
                    .ok_or_else(|| Error::Unknown("agent".into()))?;
                if a.current.is_some() {
                    return Err(Error::InvalidTransition(
                        "compress at a model boundary".into(),
                    ));
                }
                let session = a.session;
                if self.historians.contains_key(&session) {
                    return Err(Error::InvalidTransition(
                        "Historian already running".into(),
                    ));
                }
                let mut source = self.session_of(session)?.clone();
                synchronize(&mut source)
                    .map_err(|error| Error::Protocol(format!("{error:?}")))?;
                let models =
                    self.config.historian.candidates(&a.model).map_err(
                        |error| Error::Configuration(error.to_string()),
                    )?;
                let thinking = self.config.historian.thinking.clone();
                let works = models
                    .into_iter()
                    .map(|model| {
                        let builder = self.builder(&model);
                        let output_limit = self.context_output_limit(&model);
                        (model, builder, output_limit)
                    })
                    .collect::<Vec<_>>();
                let (_, builder, output_limit) = &works[0];
                let tx = self.client.tx.clone();
                let application = self.client.application();
                let cancel = application.cancellation().child_token();
                let budget =
                    output_limit.unwrap_or(builder.output_reserve).min(4096);
                let plan = HistorianPlan::closed(
                    source.clone(),
                    vec![budget, (budget / 2).max(1)],
                );
                if plan.end == 0 {
                    return Ok(agent);
                }
                self.historians.insert(
                    session,
                    crate::coordinator::HistorianJob {
                        cancel: cancel.clone(),
                        agent,
                        binding_revision: a.revision,
                        policy_revision: self.snapshot.approval.revision,
                    },
                );
                tokio::task::spawn_local(async move {
                    let result = crate::components::context::historian_routed(
                        &application,
                        plan,
                        works,
                        thinking,
                        cancel,
                    )
                    .await;
                    let _ = tx
                        .send(Input::Worker(
                            crate::runner::WorkerEvent::Compartments {
                                generation: source
                                    .recovery
                                    .historian_generation,
                                session,
                                revision: source.context_revision,
                                result,
                            },
                        ))
                        .await;
                });
                Ok(agent)
            }
            _ => unreachable!("上下文命令只经上下文分派进入"),
        }
    }

    /// 工作区创建必须经宿主 Client 完成。
    ///
    /// 管理命令通道不持有工作区路径的信任边界，直接拒绝。
    fn command_create_workspace(&self) -> Result<Id> {
        Err(Error::InvalidTransition(
            "workspace operation must go through Client".into(),
        ))
    }

    /// 拒绝经命令通道同步加载语言工具。
    ///
    /// 语言后端准备需要异步入口，管理命令只返回明确错误。
    fn command_load_lua(&self) -> Result<Id> {
        Err(Error::InvalidArguments(
            "语言工具须经宿主异步准备入口加载".into(),
        ))
    }

    /// 撤销工具当前注册代次并清理快照中的声明。
    ///
    /// 未登记的工具名按未知实体拒绝，成功时发布一次变更。
    fn command_unload_tool(&mut self, name: String) -> Result<Id> {
        self.registrations
            .remove(&name)
            .ok_or_else(|| Error::Unknown(name.clone()))?;
        self.snapshot.lua_tools.retain(|d| d.name != name);
        self.publish(EventKind::Changed);
        Ok(0)
    }

    /// 发送 Agent 间数据邮件。
    ///
    /// 收发双方、正文和回复关联都经校验后才写入快照并发布。
    fn command_send(
        &mut self,
        from: Id,
        to: Id,
        task: Option<Id>,
        reply_to: Option<Id>,
        text: String,
    ) -> Result<Id> {
        self.ensure_agent_available(from)?;
        self.ensure_agent_available(to)?;
        if !self.snapshot.agents.contains_key(&from)
            || !self.snapshot.agents.contains_key(&to)
            || text.trim().is_empty()
            || text.len() > 2_097_152
        {
            return Err(Error::InvalidArguments(
                "invalid mailbox target/message".into(),
            ));
        }
        if reply_to.is_some_and(|id| {
            !self
                .snapshot
                .mail
                .iter()
                .any(|m| m.id == id && m.from == to && m.to == from)
        }) {
            return Err(Error::InvalidArguments(
                "invalid reply association".into(),
            ));
        }
        let id = self.id();
        self.snapshot.mail.push(Mail {
            delivery: MailDelivery::Pending,
            id,
            from,
            to,
            task,
            reply_to,
            text,
        });
        self.queue_mail(to);
        self.publish(EventKind::Changed);
        Ok(id)
    }

    pub(crate) fn answer(&mut self, id: Id, answer: String) -> Result<Id> {
        let i = self
            .snapshot
            .interactions
            .get(&id)
            .ok_or_else(|| Error::Unknown("interaction".into()))?;
        if i.expired
            || i.answer.is_some()
            || self.snapshot.execution(i.task).unwrap().lease != i.lease
        {
            return Err(Error::InvalidTransition("interaction expired".into()));
        }
        let answer = answers::normalize(&i.kind, answer)?;
        let typed = match &i.kind {
            InteractionKind::Approval { .. } => {
                crate::components::policy::Answer::Approval {
                    allowed: answer == "allow",
                }
            }
            InteractionKind::Question { .. } => {
                crate::components::policy::Answer::User {
                    text: answer.clone(),
                }
            }
        };
        let sender = self.answers.remove(&id).ok_or_else(|| {
            Error::InvalidTransition("interaction no longer waiting".into())
        })?;
        if sender.is_closed() {
            return Err(Error::InvalidTransition(
                "interaction cancelled".into(),
            ));
        }
        if answer == "deny"
            && matches!(i.kind, InteractionKind::Approval { .. })
        {
            let error = crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::Human,
                self.snapshot.approval.revision,
            );
            let run = i.run;
            if let Some((spec, call)) = self.waiting_approvals.get(&id).cloned()
            {
                self.audit_permission_failure(run, &spec, &call, &error);
            }
            self.confirm(sender, Err(error));
        } else {
            self.confirm_answer(sender, typed);
        }
        if let Some((_, call)) = self.waiting_approvals.remove(&id) {
            self.auto_grants
                .remove(&(self.snapshot.interactions[&id].run, call.id));
        }
        self.snapshot.interactions.get_mut(&id).unwrap().answer = Some(answer);
        tracing::info!(
            event = "interaction_answered",
            interaction = id,
            "用户已回答交互请求；不记录回答正文"
        );
        self.publish(EventKind::Changed);
        Ok(id)
    }
}
