//! 实时业务授权：由Coordinator读取当前角色、父任务链、lease和工具代次
//!
//! 模型可见工具快照仅用于请求构造，不能替代执行时检查。
//! 人工批准、YOLO和正则仅满足确认步骤，不能扩大角色或工作区能力
use super::Authorization;
use crate::components::journal::session_load::{INTERFACE, SessionLoadClient};
use crate::coordinator::Engine;
use crate::*;
use serde_json::json;
use tokio::sync::oneshot;

fn history_storage_error(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("历史会话读取失败：{error}"))
}

/// 授权分派前冻结的实时主体与结算结果。
struct AuthorizeState {
    /// 当前 Run 身份。
    run: Id,
    /// 当前 Run 的 Agent。
    agent: Agent,
    /// 当前 Run 的执行记录。
    task: Execution,
    /// 当前实时角色。
    role: Role,
    /// 是否已有有效批准，含策略自动批准。
    approved: bool,
    /// 是否仍需等待人工确认。
    needs_confirmation: bool,
}

impl Engine {
    /// 等批准、等锁和异步准备之后均需复核，拒绝排队期间已撤权或已被替换的调用
    pub(crate) fn check_tool_authority(
        &self,
        run: Id,
        spec: &ToolSpec,
    ) -> Result<()> {
        if spec.name == "agent.handoff" {
            self.handoff_task(run)?;
        }
        self.check_btw_sources(run)?;
        self.check_btw_tool(run, spec)?;
        if *spec == crate::btw::feedback_spec()
            && self
                .snapshot
                .subagents
                .get(&run)
                .is_some_and(|domain| domain.read_only)
        {
            return Ok(());
        }
        if crate::task_tools::is_exit(&spec.name) {
            self.check_task_completion(run)?;
            if !crate::task_tools::exit_specs().contains(spec)
                || !self.run_of(run)?.tools.contains(spec)
            {
                return Err(Error::TaskCompletionRejected(
                    TaskCompletionRejection::Stale,
                ));
            }
            return Ok(());
        }
        let r = self.run_of(run)?;
        let a = self.snapshot.subject(r.agent).ok_or(Error::Cancelled)?;
        let t = self.snapshot.execution(r.task).ok_or(Error::Cancelled)?;
        let role = self.role_of(&a.role)?;
        let live = self.capabilities.resolve(role)?;
        let control = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if control.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut ancestor = run;
        while let Some(domain) = self.snapshot.subagents.get(&ancestor) {
            let Some(parent_run) = domain.parent_run else {
                break;
            };
            let parent = self
                .snapshot
                .runs
                .get(&parent_run)
                .ok_or(Error::Cancelled)?;
            // 父 Run 的冻结工具只证明原准入，当前 hardcap 随角色撤权实时收窄。
            if !self.task_allows(parent.task, &spec.name, &spec.permission) {
                return Err(crate::permission::PermissionDenied::error(
                    crate::permission::DenialKind::HardBoundary,
                    self.snapshot.approval.revision,
                ));
            }
            if !parent.tools.iter().any(|tool| {
                tool.name == spec.name
                    && tool.generation == spec.generation
                    && tool.permission == spec.permission
            }) {
                return Err(crate::permission::PermissionDenied::error(
                    crate::permission::DenialKind::Generation,
                    self.snapshot.approval.revision,
                ));
            }
            ancestor = parent_run;
        }
        if spec.name == "subagent" && self.snapshot.supervisors.contains(&a.id)
        {
            return Err(Error::PermissionDenied(
                "主管身份禁止内部 subagent".into(),
            ));
        }
        if !live.retains(&control.selection, &spec.name)
            || !r.tools.iter().any(|frozen| {
                frozen.name == spec.name && frozen.generation == spec.generation
            })
        {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::Stale,
                self.snapshot.approval.revision,
            ));
        }
        if self
            .controls
            .get(&run)
            .is_none_or(|control| control.cancel.is_cancelled())
            || t.lease != r.lease
        {
            return Err(Error::Cancelled);
        }
        if spec.generation != 0 && !self.tools.available(spec) {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::Generation,
                self.snapshot.approval.revision,
            ));
        }
        if !self.task_allows(t.id, &spec.name, &spec.permission)
            || !self.role_allows(role, &spec.name, &spec.permission)
            || t.authority
                .as_ref()
                .is_some_and(|v| !v.contains(&spec.name))
            || t.ceiling.as_ref().is_some_and(|c| {
                !self.role_allows(c, &spec.name, &spec.permission)
            })
        {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::HardBoundary,
                self.snapshot.approval.revision,
            ));
        }
        Ok(())
    }

    /// 交接只改变显式Task的执行者；普通Turn与内部子执行保留原归属。
    fn handoff_task(&self, run: Id) -> Result<&Task> {
        let run = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        let ExecutionSubject::Task(task) = run.subject else {
            return Err(Error::InvalidTransition(
                "agent.handoff requires an explicit Task".into(),
            ));
        };
        self.snapshot
            .tasks
            .get(&task)
            .filter(|task| task.id == run.task)
            .ok_or(Error::Cancelled)
    }
    pub(super) async fn authorize_prepared(
        &mut self,
        run: Id,
        mut spec: ToolSpec,
        call: ToolCall,
        approved: bool,
        catalog: Option<Vec<ToolSpec>>,
    ) -> Result<Authorization> {
        let cold_context =
            self.cold_context_selector(&spec.name, &call.arguments);
        if !self.needs_tool_preparation(&spec.name, &call.arguments) {
            return self.authorize(run, spec, call, approved, catalog);
        }
        Self::normalize_and_validate(&mut spec, &call)?;
        self.check_live_authority(run, &spec, &call)?;
        let (needs_confirmation, settled) =
            self.settle_approval(run, &spec, &call, approved)?;
        let (agent, task, role) = self.current_authority(run)?;
        let state = AuthorizeState {
            run,
            agent,
            task,
            role,
            approved: settled,
            needs_confirmation,
        };
        self.record_tool_start(run, &spec, &call, state.agent.id);
        if spec.name == "group.read" {
            return self.authorize_group_read(&state, &spec, &call).await;
        }
        if spec.name == "history.read" {
            return self
                .authorize_history_managed(&state, &spec, &call, approved)
                .await;
        }
        if let Some(id) = cold_context {
            if needs_confirmation && !settled {
                return self.defer_approval(&state, &spec, &call);
            }
            let retained = self
                .load_authorized_context_selector(
                    &state.agent,
                    &state.task,
                    &spec.name,
                    &call.arguments,
                    id,
                )
                .await;
            if self.client.application().cancellation().is_cancelled() {
                return Err(Error::Cancelled);
            }
            self.check_live_authority(run, &spec, &call)?;
            let (confirmation, allowed) =
                self.settle_approval(run, &spec, &call, approved)?;
            if confirmation && !allowed {
                return self.defer_approval(&state, &spec, &call);
            }
            let (agent, task, _) = self.current_authority(run)?;
            return self.apply_prepared_context_selector(
                &agent,
                &task,
                &spec.name,
                &call.arguments,
                retained,
            );
        }
        if !settled {
            return self.defer_approval(&state, &spec, &call);
        }
        match spec.name.as_str() {
            "subagent" => self.start_subagent(run, &call).await,
            "agent.create" => self.authorize_agent_create(&state, &call).await,
            _ => unreachable!("创建准备仅接受创建工具"),
        }
    }

    pub(super) fn needs_tool_preparation(
        &self,
        name: &str,
        args: &serde_json::Value,
    ) -> bool {
        matches!(name, "subagent" | "agent.create" | "group.read")
            || (name == "history.read" && self.client.uses_cold_sessions())
            || self.cold_context_selector(name, args).is_some()
    }

    async fn authorize_group_read(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        use crate::collaboration::{Action, Principal};
        let Action::Read {
            group,
            after,
            limit,
        } = crate::collaboration_tools::parse(
            &spec.name,
            call.arguments.clone(),
        )?
        else {
            return Err(Error::Protocol("群读取工具必须绑定 Read 动作".into()));
        };
        let principal = Principal::Agent {
            agent: state.agent.id,
            run: state.run,
        };
        let result = self
            .collaboration_read_managed(&principal, group, after, limit)
            .await?;
        self.check_live_authority(state.run, spec, call)?;
        Ok(Authorization::Special(result))
    }

    pub(super) fn authorize(
        &mut self,
        run: Id,
        mut spec: ToolSpec,
        call: ToolCall,
        approved: bool,
        catalog: Option<Vec<ToolSpec>>,
    ) -> Result<Authorization> {
        Self::normalize_and_validate(&mut spec, &call)?;
        if spec.name == "btw.parent" {
            return self.authorize_btw_parent(run, &spec, &call);
        }
        self.check_live_authority(run, &spec, &call)?;
        let (needs_confirmation, approved) =
            self.settle_approval(run, &spec, &call, approved)?;
        let (agent, task, role) = self.current_authority(run)?;
        let state = AuthorizeState {
            run,
            agent,
            task,
            role,
            approved,
            needs_confirmation,
        };
        self.record_tool_start(run, &spec, &call, state.agent.id);
        if let Some(result) =
            self.dispatch_special_tool(&spec, &call, &state, catalog)?
        {
            return Ok(result);
        }
        if !self.tools.available(&spec) {
            return Err(Error::ToolUnavailable(spec.name));
        }
        let confirm = state.needs_confirmation;
        self.snapshot.runs.get_mut(&run).unwrap().state =
            RunState::ExecutingTools;
        tracing::debug!(
            event = "tool_authorized",
            run,
            agent = state.agent.id,
            task = state.task.id,
            tool = %spec.name,
            approved = state.approved,
            "工具权限检查"
        );
        if !state.approved && confirm {
            if let Some(execution) = self
                .snapshot
                .tools
                .iter_mut()
                .find(|t| t.run == run && t.id == call.id)
            {
                execution.state = "awaiting_approval".into();
            }
            return self.approval_interaction(run, spec, call);
        }
        self.snapshot.execution_mut(state.task.id).unwrap().state =
            TaskState::Running;
        if let Some(execution) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|t| t.run == run && t.id == call.id)
        {
            execution.state = "running".into();
        }
        self.publish(EventKind::Changed);
        Ok(Authorization::Allowed)
    }

    /// 普通与特殊分派共享调用记录，返回观测始终能绑定同一计时起点。
    fn record_tool_start(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
        agent: Id,
    ) {
        if let Some(tool) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|tool| tool.run == run && tool.id == call.id)
        {
            if matches!(
                tool.state.as_str(),
                "awaiting_approval" | "awaiting_resource"
            ) {
                tool.state = "running".into();
            }
            return;
        }
        self.snapshot.tools.push(ToolExecution {
            tool_session: Some(self.client.application().instance_id().into()),
            tool_generation: spec.generation,
            approval: self.auto_grants.get(&(run, call.id.clone())).cloned(),
            id: call.id.clone(),
            run,
            agent,
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            state: "running".into(),
            output: None,
            error: None,
            progress: String::new(),
            started_ms: crate::now_ms(),
            finished_ms: None,
        });
    }
    /// 上下文工具按动作收紧写权限，再执行统一参数Schema校验。
    fn normalize_and_validate(
        spec: &mut ToolSpec,
        call: &ToolCall,
    ) -> Result<()> {
        if matches!(spec.name.as_str(), "ctx_memory" | "ctx_note")
            && !matches!(
                call.arguments["action"].as_str(),
                Some("get" | "read" | "list")
            )
        {
            spec.permission = Permission::Write;
        }
        crate::schema::validate(&spec.input, &call.arguments)
    }
    /// btw.parent 只允许内置反馈代次，旁路范围仍由旁路检查约束。
    fn authorize_btw_parent(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.check_btw_tool(run, spec)?;
        if *spec != crate::btw::feedback_spec() {
            return Err(Error::PermissionDenied("btw 工具代次无效".into()));
        }
        self.record_tool_start(run, spec, call, self.run_of(run)?.agent);
        self.btw_parent(run, call)
    }
    /// 实时角色与归属检查；失败保留原错误并写入脱敏拒绝审计。
    fn check_live_authority(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<()> {
        if let Err(error) = self
            .check_tool_authority(run, spec)
            .and_then(|()| self.check_permission_path(run, spec, call))
        {
            self.audit_permission_failure(run, spec, call, &error);
            return Err(error);
        }
        Ok(())
    }
    /// 结算字段策略与自动批准，返回是否仍需确认及最终允许位。
    fn settle_approval(
        &mut self,
        run: Id,
        spec: &ToolSpec,
        call: &ToolCall,
        approved: bool,
    ) -> Result<(bool, bool)> {
        let needs_confirmation = self.confirmation_required(run, spec)?;
        let decision = self.permission_decision(run, spec, call)?;
        if let crate::permission::Decision::Deny(denial) = decision {
            return Err(Error::PermissionRejected(denial));
        }
        let policy_allowed =
            matches!(decision, crate::permission::Decision::Allow { .. });
        // 任一祖先要求确认时，实际写入和特殊写工具均须等待同一批准门。
        let needs_confirmation = needs_confirmation
            || matches!(decision, crate::permission::Decision::Ask);
        if needs_confirmation
            && let crate::permission::Decision::Allow { source, rule } =
                &decision
        {
            self.record_auto_grant(
                run,
                &call.id,
                &spec.name,
                ApprovalSource::Policy {
                    source: source.clone(),
                    rule: rule.clone(),
                    revision: self.snapshot.approval.revision,
                },
            );
        }
        let source = if needs_confirmation && !policy_allowed {
            self.automatic_permission_source(run, spec, call)?
        } else {
            None
        };
        let was_auto = self.auto_grants.contains_key(&(run, call.id.clone()));
        if approved && was_auto && source.is_none() && !policy_allowed {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::Stale,
                self.snapshot.approval.revision,
            ));
        }
        let approved = if let Some(source) = source {
            let (label, rule) = match &source {
                ApprovalSource::Yolo { .. } => ("yolo", None),
                ApprovalSource::Rule { id, .. } => {
                    ("legacy", Some(id.to_string()))
                }
                ApprovalSource::Policy { source, rule, .. } => {
                    (source.as_str(), rule.clone())
                }
            };
            self.audit_permission_approval(run, &call.id, label, rule);
            self.record_auto_grant(run, &call.id, &spec.name, source);
            true
        } else {
            policy_allowed || (approved && !was_auto)
        };
        if approved
            && !policy_allowed
            && !self.auto_grants.contains_key(&(run, call.id.clone()))
        {
            self.audit_permission_approval(run, &call.id, "human", None);
        }
        Ok((needs_confirmation, approved))
    }
    /// 读取当前 Run 的实时主体；分派与通用执行共用这份冻结副本。
    fn current_authority(&self, run: Id) -> Result<(Agent, Execution, Role)> {
        let r = self.run_of(run)?.clone();
        if self.snapshot.retired_agents.contains_key(&r.agent)
            || self
                .snapshot
                .agent_lifecycle
                .keys()
                .any(|agent| self.lifecycle_owns_agent(*agent, r.agent))
        {
            return Err(Error::Cancelled);
        }
        let a = self
            .snapshot
            .subject(r.agent)
            .ok_or(Error::Cancelled)?
            .clone();
        let t = self
            .snapshot
            .execution(r.task)
            .ok_or(Error::Cancelled)?
            .clone();
        let role = self.role_of(&a.role)?.clone();
        Ok((a, t, role))
    }
    /// 按工具名分派特殊分支；未命中时返回 None 继续通用执行。
    fn dispatch_special_tool(
        &mut self,
        spec: &ToolSpec,
        call: &ToolCall,
        state: &AuthorizeState,
        catalog: Option<Vec<ToolSpec>>,
    ) -> Result<Option<Authorization>> {
        match spec.name.as_str() {
            "task_complete" | "task_stop" | "task_review" => {
                // 公共授权 API 只授权，完成提交由 Worker 私有 Scope 能力执行。
                return Ok(Some(Authorization::Allowed));
            }
            "task.manage" if !state.approved => {
                return self.defer_approval(state, spec, call).map(Some);
            }
            "task.manage" => {
                return self.manage_task_tool(state.run, call).map(Some);
            }
            "subagent" if !state.approved => {
                return self.defer_approval(state, spec, call).map(Some);
            }
            "subagent" => {
                return Err(Error::Protocol(
                    "子Agent创建需要异步指令准备".into(),
                ));
            }
            "component.load" | "component.retire" | "agent.create"
            | "agent.delegate" | "agent.handoff" | "group.manage"
                if !state.approved =>
            {
                return self.defer_approval(state, spec, call).map(Some);
            }
            "agent.handoff" => {
                return self.authorize_handoff(state, call).map(Some);
            }
            "component.load" => {
                return self
                    .authorize_component_load(state, spec, call)
                    .map(Some);
            }
            "component.retire" => {
                return self.authorize_component_retire(call).map(Some);
            }
            "tools.list" => {
                return self
                    .authorize_tool_directory(
                        state,
                        catalog.unwrap_or_default(),
                    )
                    .map(Some);
            }
            "tools.capabilities" => {
                return self
                    .authorize_tool_capabilities(
                        state,
                        call,
                        catalog.unwrap_or_default(),
                    )
                    .map(Some);
            }
            "agent.create" => {
                return Err(Error::Protocol(
                    "Agent创建需要异步指令准备".into(),
                ));
            }
            "history.read" => {
                return self.authorize_history(state, call).map(Some);
            }
            "ctx_memory" | "ctx_note"
                if !state.approved && state.needs_confirmation =>
            {
                return self.defer_approval(state, spec, call).map(Some);
            }
            "ctx_memory" | "ctx_note" => {
                return self
                    .authorize_knowledge_tool(state, spec, call)
                    .map(Some);
            }
            "ctx_reduce" | "ctx_expand" | "ctx_search" => {
                return self
                    .authorize_context_tool(state, spec, call)
                    .map(Some);
            }
            "agent.send" => {
                return self.authorize_agent_send(state, call).map(Some);
            }
            "group.read" => {
                return Err(Error::Protocol("群消息读取需要受管分页".into()));
            }
            "group.send" | "group.manage" => {
                let action = crate::collaboration_tools::parse(
                    &spec.name,
                    call.arguments.clone(),
                )?;
                let result = self.collaborate(
                    crate::collaboration::Principal::Agent {
                        agent: state.agent.id,
                        run: state.run,
                    },
                    action,
                )?;
                return Ok(Some(Authorization::Special(result)));
            }
            "agent.delegate" => {
                return self.authorize_agent_delegate(state, call).map(Some);
            }
            "agent.ask" => {
                return self.authorize_agent_ask(state, call).map(Some);
            }
            "acp.bridge" => {
                return self.authorize_acp_bridge(state, spec, call).map(Some);
            }
            _ => {}
        }
        Ok(None)
    }
    /// 进入人工批准等待；批准后由原调用重放本分派。
    fn defer_approval(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        if let Some(tool) = self
            .snapshot
            .tools
            .iter_mut()
            .find(|tool| tool.run == state.run && tool.id == call.id)
        {
            tool.state = "awaiting_approval".into();
        }
        self.approval_interaction(state.run, spec.clone(), call.clone())
    }
    /// 卸载已注册组件并回报退役结果。
    fn authorize_component_retire(
        &mut self,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.command_internal(Command::UnloadTool {
            name: call.arguments["name"].as_str().unwrap_or("").into(),
        })?;
        Ok(Authorization::Special(json!({"retired":true})))
    }
    /// 发布当前主体的工具目录。
    fn authorize_tool_directory(
        &self,
        state: &AuthorizeState,
        catalog: Vec<ToolSpec>,
    ) -> Result<Authorization> {
        self.tool_directory(&state.agent, &state.task, catalog)
    }
    /// 解释当前主体的授权边界与候选参数。
    fn authorize_tool_capabilities(
        &self,
        state: &AuthorizeState,
        call: &ToolCall,
        catalog: Vec<ToolSpec>,
    ) -> Result<Authorization> {
        self.tool_capabilities(
            state.run,
            &state.agent,
            &state.task,
            &call.arguments,
            catalog,
        )
    }
    /// 读取历史前复核实时角色与归属。
    fn authorize_history(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.history(
            &state.agent,
            &state.task,
            call.arguments.clone(),
            (state.run, &call.id),
        )
    }
    /// Read a retained session without promoting it into the live Actor.
    async fn authorize_history_managed(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
        approved: bool,
    ) -> Result<Authorization> {
        if state.needs_confirmation && !state.approved {
            return self.defer_approval(state, spec, call);
        }
        let run = call.arguments["run"].as_u64().unwrap_or(0);
        self.history_run(&state.agent, &state.task, run)?;
        let app = self.client.application();
        let scope = app
            .scope_root("history.read.retained", vec![INTERFACE.into()])
            .await
            .map_err(history_storage_error)?;
        let result = self
            .read_history_with_storage(state, spec, call, approved, &scope)
            .await;
        let cleanup = scope.close().await.map_err(history_storage_error);
        result.and_then(|authorization| cleanup.map(|_| authorization))
    }

    async fn read_history_with_storage(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
        approved: bool,
        scope: &composition_host::Scope,
    ) -> Result<Authorization> {
        let run = call.arguments["run"].as_u64().unwrap_or(0);
        let object = scope
            .require(INTERFACE)
            .await
            .map_err(history_storage_error)?;
        let client = SessionLoadClient::new(object, scope.context())
            .map_err(history_storage_error)?;
        let durable = if self.snapshot.run_sessions.contains_key(&run) {
            None
        } else {
            client
                .locate_retained_run(run)
                .await
                .map_err(history_storage_error)??
        };
        self.check_live_authority(state.run, spec, call)?;
        let (confirmation, allowed) =
            self.settle_approval(state.run, spec, call, approved)?;
        if confirmation && !allowed {
            return self.defer_approval(state, spec, call);
        }
        let (agent, task, _) = self.current_authority(state.run)?;
        let source = self.history_run(&agent, &task, run)?;
        let session = self.history_session_id(source, durable)?;
        if self.snapshot.sessions.contains_key(&session) {
            return self.history_from_live_session(
                &agent,
                &task,
                call.arguments.clone(),
                session,
                (state.run, &call.id),
            );
        }
        let archived = client
            .run_metadata(run)
            .await
            .map_err(history_storage_error)??;
        self.check_live_authority(state.run, spec, call)?;
        let (confirmation, allowed) =
            self.settle_approval(state.run, spec, call, approved)?;
        if confirmation && !allowed {
            return self.defer_approval(state, spec, call);
        }
        let (agent, task, _) = self.current_authority(state.run)?;
        self.check_archived_history_run(&agent, &task, run, archived)?;
        let body = client
            .load(session)
            .await
            .map_err(history_storage_error)??;
        self.check_live_authority(state.run, spec, call)?;
        let (confirmation, allowed) =
            self.settle_approval(state.run, spec, call, approved)?;
        if confirmation && !allowed {
            return self.defer_approval(state, spec, call);
        }
        let (agent, task, _) = self.current_authority(state.run)?;
        self.check_archived_history_run(&agent, &task, run, archived)?;
        self.cold_history(
            &agent,
            &task,
            &call.arguments,
            body,
            (state.run, &call.id),
        )
    }

    /// 知识工具沿用当前主体与实时授权。
    fn authorize_knowledge_tool(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.knowledge_tool(
            &state.agent,
            &state.task,
            &spec.name,
            call.arguments.clone(),
        )
    }
    /// 上下文工具沿用稳定来源与实时授权。
    fn authorize_context_tool(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.context_tool(
            state.run,
            &state.agent,
            &state.task,
            &spec.name,
            call.arguments.clone(),
        )
    }
    /// 发送代理消息；目标由工具参数显式指定。
    fn authorize_agent_send(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let to = call.arguments["to"]
            .as_u64()
            .ok_or_else(|| Error::InvalidArguments("to".into()))?;
        let id = self.command_internal(Command::Send {
            from: state.agent.id,
            to,
            task: Some(state.task.id),
            reply_to: call
                .arguments
                .get("reply_to")
                .map(|value| {
                    value.as_u64().ok_or_else(|| {
                        Error::InvalidArguments("reply_to".into())
                    })
                })
                .transpose()?,
            text: call.arguments["text"].as_str().unwrap_or("").into(),
        })?;
        let delivery = &self
            .snapshot
            .mail
            .iter()
            .find(|mail| mail.id == id)
            .ok_or(Error::Cancelled)?
            .delivery;
        Ok(Authorization::Special(json!({
            "message": id, "saved": true, "delivery": delivery,
        })))
    }
    /// 向用户提问；选项由宿主交互层补充。
    fn authorize_agent_ask(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        self.interaction(
            state.run,
            InteractionKind::Question {
                question: call.arguments["question"]
                    .as_str()
                    .unwrap_or("")
                    .into(),
                options: vec![],
            },
        )
    }
    /// 外部权限桥只接受宿主后端主体，并回报任务运行状态。
    fn authorize_acp_bridge(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        if state.agent.backend.is_none()
            || spec.generation != 0
            || spec.permission != Permission::Execute
        {
            return Err(Error::PermissionDenied("外部权限桥主体无效".into()));
        }
        if !state.approved && state.needs_confirmation {
            return self.defer_approval(state, spec, call);
        }
        // 这是宿主权限决定，不能制造本地工具执行证明。
        self.snapshot.execution_mut(state.task.id).unwrap().state =
            TaskState::Running;
        self.publish(EventKind::Changed);
        Ok(Authorization::Allowed)
    }
    /// 交接只改变显式Task的执行者；失败时恢复来源域冻结记录。
    fn authorize_handoff(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let target = call.arguments["agent"]
            .as_u64()
            .ok_or_else(|| Error::InvalidArguments("agent".into()))?;
        let target_agent = self
            .snapshot
            .agents
            .get(&target)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let target_role = self.role_of(&target_agent.role)?;
        if self
            .capabilities
            .resolve(target_role)?
            .names()
            .iter()
            .any(|tool| {
                !self
                    .capabilities
                    .resolve(&state.role)
                    .is_ok_and(|s| s.contains(tool))
            })
            || (target_role.write && !state.role.write)
            || (target_role.execute && !state.role.execute)
            || (target_role.manage && !state.role.manage)
        {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::HardBoundary,
                self.snapshot.approval.revision,
            ));
        }
        let mut ceiling = state.role.clone();
        ceiling.tools = self.capabilities.resolve(&state.role)?.names();
        ceiling.capabilities.clear();
        // 在交接发布前冻结来源域；命令的前置校验失败时恢复原值。
        let previous = self
            .snapshot
            .tasks
            .get_mut(&state.task.id)
            .ok_or(Error::Cancelled)?
            .handoff_ceilings
            .insert(state.run, ceiling);
        let result = self.command_internal(Command::Handoff {
            task: state.task.id,
            agent: target,
            revision: state.task.revision,
        });
        if result.is_err() {
            let ceilings = &mut self
                .snapshot
                .tasks
                .get_mut(&state.task.id)
                .ok_or(Error::Cancelled)?
                .handoff_ceilings;
            if let Some(previous) = previous {
                ceilings.insert(state.run, previous);
            } else {
                ceilings.remove(&state.run);
            }
        }
        result?;
        Ok(Authorization::Special(json!({"handoff_requested":target})))
    }
    /// 异步准备Lua工具，授权只返回待准备的等待句柄。
    fn authorize_component_load(
        &mut self,
        state: &AuthorizeState,
        spec: &ToolSpec,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let definition: LuaToolDefinition =
            serde_json::from_value(call.arguments.clone())?;
        crate::tools::validate_spec(&definition.spec())?;
        let client = self.client.clone();
        let (reply, wait) = oneshot::channel();
        let spec = spec.clone();
        let call = call.clone();
        let run = state.run;
        tokio::task::spawn_local(async move {
            let result: Result<crate::components::policy::Answer> = async {
                let compiled = LuaTools::prepare(
                    &client.application(),
                    &definition.spec(),
                    definition.source.clone(),
                )
                .await?;
                let (reply, response) = oneshot::channel();
                let prepared = crate::coordinator::PreparedLua {
                    definition,
                    compiled,
                    reply,
                    origin: Some((run, spec, call)),
                };
                client
                    .tx
                    .send(crate::coordinator::Input::PreparedLua(Box::new(
                        prepared,
                    )))
                    .await
                    .map_err(|_| Error::Interrupted)?;
                response.await.map_err(|_| Error::Interrupted)??;
                Ok(crate::components::policy::Answer::PreparedLua)
            }
            .await;
            let _ = reply.send(result);
        });
        Ok(Authorization::Pending(wait))
    }
    /// 创建代理前复核目标角色的能力与写/执行/管理上限。
    async fn authorize_agent_create(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let request =
            crate::agent_creation::parse_tool(call.arguments.clone())?;
        let mut ceiling = state.role.clone();
        ceiling.tools = self
            .context_tools(
                &state.agent,
                Some(&state.task),
                self.snapshot.catalog.clone(),
            )?
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        ceiling.capabilities.clear();
        let id = self
            .create_independent_agent(
                request,
                Some(crate::agent_creation::CreatedAgentGrant {
                    creator: state.agent.id,
                    source_execution: state.task.id,
                    ceiling,
                }),
            )
            .await?;
        Ok(Authorization::Special(json!({"agent":id})))
    }
    /// 委派创建子任务；分配失败时标记失败并保留原错误。
    fn authorize_agent_delegate(
        &mut self,
        state: &AuthorizeState,
        call: &ToolCall,
    ) -> Result<Authorization> {
        let agent = call.arguments["agent"]
            .as_u64()
            .ok_or_else(|| Error::InvalidArguments("agent".into()))?;
        if !self.snapshot.agents.contains_key(&agent) {
            return Err(Error::Unknown("delegate target".into()));
        }
        let id = self.insert_delegated_task(
            state.run,
            call.arguments["title"].as_str().unwrap_or("").into(),
            call.arguments["acceptance"].as_str().unwrap_or("").into(),
        )?;
        if let Err(error) = self.command_internal(Command::Assign {
            task: id,
            agent,
            revision: 0,
        }) {
            let task = self.snapshot.execution_mut(id).unwrap();
            task.state = TaskState::Failed;
            task.error = Some(error.clone());
            task.revision += 1;
            self.publish(EventKind::Changed);
            return Err(error);
        }
        Ok(Authorization::Special(json!({
            "task": id, "agent": agent, "status": "assigned",
        })))
    }
    fn approval_interaction(
        &mut self,
        run: Id,
        spec: ToolSpec,
        call: ToolCall,
    ) -> Result<Authorization> {
        let result = self.interaction(
            run,
            InteractionKind::Approval {
                tool: spec.name.clone(),
                arguments: call.arguments.clone(),
            },
        )?;
        let id = self.snapshot.next_id;
        self.waiting_approvals.insert(id, (spec, call));
        Ok(result)
    }
    pub(crate) fn interaction(
        &mut self,
        run: Id,
        kind: InteractionKind,
    ) -> Result<Authorization> {
        let r = self.run_of(run)?.clone();
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        let question = matches!(kind, InteractionKind::Question { .. });
        tracing::info!(
            event = "interaction_requested",
            interaction = id,
            run,
            agent = r.agent,
            task = r.task,
            question,
            "等待用户交互"
        );
        self.snapshot.interactions.insert(
            id,
            Interaction {
                id,
                agent: r.agent,
                task: r.task,
                run,
                lease: r.lease,
                kind,
                answer: None,
                expired: false,
            },
        );
        self.answers.insert(id, tx);
        self.snapshot.execution_mut(r.task).unwrap().state =
            TaskState::AwaitingInput;
        self.snapshot.runs.get_mut(&run).unwrap().state =
            RunState::AwaitingInput;
        self.publish(EventKind::Changed);
        Ok(if question {
            Authorization::Question(rx)
        } else {
            Authorization::Wait(rx)
        })
    }
}
pub(super) fn special_specs() -> Vec<ToolSpec> {
    let mut specs = [
        (
            "tools.list",
            Permission::Read,
            json!({
                "type": "object", "additionalProperties": false
            }),
        ),
        (
            "tools.capabilities",
            Permission::Read,
            super::capabilities::schema(),
        ),
        (
            "component.load",
            Permission::Manage,
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "input": {"type": "object"},
                    "output": {"type": "object"},
                    "source": {"type": "string", "maxLength": 131072}
                },
                "required": ["name", "description", "input", "output", "source"],
                "additionalProperties": false
            }),
        ),
        (
            "component.retire",
            Permission::Manage,
            json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"],
                "additionalProperties": false
            }),
        ),
        (
            "agent.create",
            Permission::Manage,
            crate::agent_creation::tool_schema(),
        ),
        (
            "history.read",
            Permission::Read,
            super::history::schema(),
        ),
        (
            "agent.handoff",
            Permission::Manage,
            json!({
                "type": "object",
                "properties": {"agent": {"type": "integer"}},
                "required": ["agent"],
                "additionalProperties": false
            }),
        ),
        (
            "agent.send",
            Permission::Read,
            json!({
                "type": "object",
                "properties": {
                    "to": {"type": "integer"},
                    "text": {"type": "string", "maxLength": 2097152},
                    "reply_to": {"type": "integer"}
                },
                "required": ["to", "text"],
                "additionalProperties": false
            }),
        ),
        (
            "agent.delegate",
            Permission::Manage,
            json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "integer"},
                    "title": {"type": "string"},
                    "acceptance": {"type": "string"}
                },
                "required": ["agent", "title", "acceptance"],
                "additionalProperties": false
            }),
        ),
        (
            "agent.ask",
            Permission::Read,
            json!({
                "type": "object",
                "properties": {"question": {"type": "string"}},
                "required": ["question"],
                "additionalProperties": false
            }),
        ),
    ]
    .into_iter()
    .map(|(name, permission, input)| ToolSpec {
        default_policy: None,
        name: name.into(),
        description: match name {
            "agent.send" => "发送Agent数据邮件；空闲接收者自动排队，活动接收者在后续请求接收。返回saved及delivery；回复时填写reply_to。邮件沿接收者原有权限处理。",
            "agent.delegate" => "创建并分配显式Task，支持从普通会话委派。新任务继承来源执行的实时权限与冻结上限。",
            "history.read" => super::history::DESCRIPTION,
            "tools.list" => "列出当前角色与任务共同授权的工具目录；包含工具Schema与代次，绝非组件图。旧component.list更名为tools.list，用户角色须显式改名。例：{}",
            "tools.capabilities" => super::capabilities::DESCRIPTION,
            _ => name,
        }.into(),
        input,
        output: json!({"type": "object"}),
        generation: 0,
        permission,
        parallel: true,
    })
    .chain(super::context_tools::specs())
    .chain(crate::knowledge::tools::specs())
    .chain(crate::collaboration_tools::specs())
    .collect::<Vec<_>>();
    specs.push(crate::subagent::spec());
    specs.push(crate::task_tools::management_spec());
    specs
}
