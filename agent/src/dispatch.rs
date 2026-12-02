//! 可信管理命令的单写者分派；更新检查 revision，交接等待旧 Run 收尾再换租约
use crate::coordinator::{Engine, Input};
use crate::*;

/// 新任务在首次发布前的完整初始状态。
///
/// 预算与附件由不同命令提供：`CreateTask` 用默认预算和空附件，
/// `CreateTaskWithContent` 补附件，`StartTask` 同时给出两者。
/// 把它们收进同一个草稿，快照就能一次写成终态再发布。
struct TaskDraft {
    /// 原样用户正文。
    title: String,
    /// 原样验收数据。
    acceptance: String,
    /// 可选委派父任务。
    parent: Option<Id>,
    /// 前置任务 ID。
    dependencies: Vec<Id>,
    /// 已冻结预算；`None` 表示采用受 `max_steps` 约束的默认值。
    budget: Option<TaskBudget>,
    /// 已通过 [`crate::attachments::validate_blocks`] 校验的附件。
    blocks: Vec<ContentBlock>,
}

impl Engine {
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
        let inherited = self.task_of(parent)?.authority.as_ref();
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
        if let Some(parent) = &self.task_of(parent)?.ceiling {
            role.write &= parent.write;
            role.execute &= parent.execute;
            role.manage &= parent.manage;
        }
        Ok(role)
    }

    /// 把草稿写入快照并返回新任务 ID，**不发布**任何事件。
    ///
    /// 调用方须在任务完全就绪后发布唯一一次 `Changed`。
    /// [`Engine::publish`] 会克隆整份快照压入检查点再写进日志，
    /// 因此中途发布会把预算、归属或附件尚未落位的中间态固化进
    /// 回放记录，并让订阅者看到一个不自洽的任务。
    fn insert_task(&mut self, draft: TaskDraft) -> Result<Id> {
        let TaskDraft {
            title,
            acceptance,
            parent,
            dependencies,
            budget,
            blocks,
        } = draft;
        if title.trim().is_empty()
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
        Ok(id)
    }

    pub(crate) fn command(&mut self, command: Command) -> Result<Id> {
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
            Command::StartTask {
                agent,
                title,
                acceptance,
                budget,
                blocks,
            } => {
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
            Command::SendMessage {
                agent,
                text,
                blocks,
            } => self.send_message(agent, text, blocks),
            Command::SetSupervisor { agent, enabled } => {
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
            Command::ClearSession { agent } => self.clear_session(agent),
            Command::Interject { agent, text } => self.interject(agent, text),
            Command::WithdrawInput { agent, id } => {
                self.withdraw_input(agent, id)
            }
            Command::StartBtw { agent, text } => self.start_btw(agent, text),
            Command::UpdateInput {
                agent,
                id,
                text,
                blocks,
            } => self.update_input(agent, id, text, blocks),
            Command::StopCurrent { agent, force } => {
                self.stop_current(agent, force)
            }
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
            Command::RegisterProvider(provider) => {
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
            Command::FlushContext { agent } => self.flush_context(agent),
            Command::CancelCurrent { agent } => {
                let task = self
                    .snapshot
                    .agents
                    .get(&agent)
                    .and_then(|a| a.current)
                    .ok_or_else(|| {
                        Error::InvalidTransition(
                            "agent has no active run".into(),
                        )
                    })?;
                self.cancel(task, false)?;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::CreateWorkspace { .. } => Err(Error::InvalidTransition(
                "workspace operation must go through Client".into(),
            )),
            Command::CreateAgent {
                name,
                role,
                model,
                workspace,
            } => {
                if !self.snapshot.roles.contains_key(&role)
                    || name.trim().is_empty()
                    || name.chars().any(char::is_control)
                {
                    return Err(Error::Configuration(
                        "unknown role or invalid agent name".into(),
                    ));
                }
                let workspace = workspace_root(&workspace)?;
                let choice = self.select_model(Some(&model));
                let model = match &choice {
                    Ok(choice) => choice.resolved.clone(),
                    Err(Error::NoAvailableModel) => String::new(),
                    Err(error) => return Err(error.clone()),
                };
                let session = self.id();
                let id = self.id();
                if let Ok(choice) = choice {
                    self.record_model_choice(id, choice);
                }
                self.snapshot.sessions.insert(
                    session,
                    Session {
                        recovery: RecoveryState {
                            project: ProjectIdentity::session_workspace(
                                &workspace,
                            ),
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
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::CreateExternalAgent {
                name,
                role,
                backend,
                workspace,
            } => {
                if backend.is_empty() || backend.len() > 128 {
                    return Err(Error::Configuration(
                        "外部执行提供者键无效".into(),
                    ));
                }
                self.client
                    .application()
                    .interfaces()
                    .describe(crate::components::execution::INTERFACE)
                    .map_err(|_| {
                        Error::Configuration("外部执行组件尚未装配".into())
                    })?;
                let id = self.command(Command::CreateAgent {
                    name,
                    role,
                    model: String::new(),
                    workspace,
                })?;
                let agent = self.snapshot.agents.get_mut(&id).unwrap();
                agent.backend = Some(backend);
                agent.model.clear();
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::CreateTaskWithContent {
                title,
                acceptance,
                parent,
                dependencies,
                blocks,
            } => {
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
            Command::CreateTask {
                title,
                acceptance,
                parent,
                dependencies,
            } => {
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
            Command::Assign {
                task,
                agent,
                revision,
            } => {
                let task_state = &self.check_revision(task, revision)?.state;
                if !matches!(
                    task_state,
                    TaskState::Unassigned
                        | TaskState::Blocked
                        | TaskState::Paused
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
            Command::Pause { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if matches!(
                    t.state,
                    TaskState::Running | TaskState::AwaitingInput
                ) {
                    let run = *t.attempts.last().unwrap();
                    if let Some(control) = self.controls.get_mut(&run) {
                        control.pause = true;
                        control.cancel.cancel();
                    }
                    self.snapshot.tasks.get_mut(&task).unwrap().state =
                        TaskState::Pausing;
                } else if matches!(
                    t.state,
                    TaskState::Queued | TaskState::Blocked
                ) {
                    self.snapshot.tasks.get_mut(&task).unwrap().state =
                        TaskState::Paused;
                } else {
                    return Err(Error::InvalidTransition(
                        "cannot pause".into(),
                    ));
                }
                self.snapshot.tasks.get_mut(&task).unwrap().revision += 1;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Resume { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if t.state != TaskState::Paused {
                    return Err(Error::InvalidTransition(
                        "task not paused".into(),
                    ));
                }
                let agent = t.assigned.ok_or_else(|| {
                    Error::InvalidTransition("unassigned".into())
                })?;
                self.check_agent(agent, task)?;
                self.assign(task, agent);
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Cancel {
                task,
                revision,
                cascade,
            } => {
                self.check_revision(task, revision)?;
                self.cancel(task, cascade)?;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Handoff {
                task,
                agent,
                revision,
            } => {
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
                    let t = self
                        .snapshot
                        .tasks
                        .get_mut(&task)
                        .ok_or(Error::Cancelled)?;
                    t.state = TaskState::Cancelling;
                    t.revision += 1;
                } else {
                    self.assign(task, agent);
                }
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Accept { task, revision } => {
                if self.check_revision(task, revision)?.state
                    != TaskState::AwaitingReview
                {
                    return Err(Error::InvalidTransition(
                        "task not awaiting review".into(),
                    ));
                }
                let t = self
                    .snapshot
                    .tasks
                    .get_mut(&task)
                    .ok_or(Error::Cancelled)?;
                t.state = TaskState::Completed;
                t.revision += 1;
                self.publish(EventKind::Changed);
                Ok(task)
            }
            Command::Rework {
                task,
                revision,
                instruction,
            } => {
                let t = self.check_revision(task, revision)?;
                if !matches!(
                    t.state,
                    TaskState::AwaitingReview
                        | TaskState::Failed
                        | TaskState::Interrupted
                ) {
                    return Err(Error::InvalidTransition(
                        "cannot rework".into(),
                    ));
                }
                let agent = t.assigned.ok_or_else(|| {
                    Error::InvalidTransition("unassigned".into())
                })?;
                self.check_agent(agent, task)?;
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
            Command::Answer {
                interaction,
                answer,
            } => self.answer(interaction, answer),
            Command::Send {
                from,
                to,
                task,
                reply_to,
                text,
            } => {
                if !self.snapshot.agents.contains_key(&from)
                    || !self.snapshot.agents.contains_key(&to)
                    || text.trim().is_empty()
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
                    id,
                    from,
                    to,
                    task,
                    reply_to,
                    text,
                });
                self.publish(EventKind::Changed);
                Ok(id)
            }
            Command::SetAgentEnabled { agent, enabled } => {
                let a = self
                    .snapshot
                    .agents
                    .get_mut(&agent)
                    .ok_or_else(|| Error::Unknown("agent".into()))?;
                a.enabled = enabled;
                a.revision += 1;
                if !enabled {
                    let tasks = self
                        .snapshot
                        .tasks
                        .values()
                        .filter(|t| {
                            t.assigned == Some(agent)
                                && !t.state.terminal()
                                && t.state != TaskState::AwaitingReview
                        })
                        .map(|t| t.id)
                        .collect::<Vec<_>>();
                    for task in tasks {
                        self.cancel(task, true)?;
                    }
                }
                self.publish(EventKind::Changed);
                Ok(agent)
            }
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
            Command::ChangeModel { agent, model } => {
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
                if a.current.is_some() {
                    return Err(Error::InvalidTransition(
                        "切换模型须等待当前Run结束".into(),
                    ));
                }
                if a.model != choice.resolved {
                    a.model = choice.resolved.clone();
                    a.revision += 1;
                }
                self.record_model_choice(agent, choice);
                self.publish(EventKind::Changed);
                Ok(agent)
            }
            Command::Compress { agent } => {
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
            Command::LoadLua(_) => Err(Error::InvalidArguments(
                "语言工具须经宿主异步准备入口加载".into(),
            )),
            Command::UnloadTool { name } => {
                self.registrations
                    .remove(&name)
                    .ok_or_else(|| Error::Unknown(name.clone()))?;
                self.snapshot.lua_tools.retain(|d| d.name != name);
                self.publish(EventKind::Changed);
                Ok(0)
            }
        }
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
        if matches!(i.kind, InteractionKind::Approval { .. })
            && answer != "allow"
            && answer != "deny"
        {
            return Err(Error::InvalidArguments("answer allow or deny".into()));
        }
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
