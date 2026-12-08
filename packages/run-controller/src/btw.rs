//! btw 的执行硬边界与绑定父会话的状态/反馈工具。
use crate::coordinator::Engine;
use crate::*;
use serde_json::json;

/// core协调器承载的可选支线能力；修改启动配置后生效。
#[derive(
    Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(rename = "BtwSettings")]
pub struct Settings {
    /// 启用显式/btw入口；关闭时拒绝创建支线且没有后台模型请求。
    pub enabled: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// 只接收已核验的内置读取路径，扩展声明 Read 无法获得旁路能力。
fn special_read(spec: &ToolSpec) -> bool {
    spec.permission == Permission::Read
        && matches!(
            spec.name.as_str(),
            "history.read"
                | "history.search"
                | "tools.list"
                | "tools.capabilities"
        )
}

pub(crate) fn feedback_spec() -> ToolSpec {
    ToolSpec {
        name: "btw.parent".into(),
        description: "查询绑定主会话的当前状态与后续消息；可附带反馈正文。目标由宿主固定。".into(),
        input: json!({
            "type": "object", "properties": {
                "feedback": {"type": "string", "maxLength": 8192}
            }, "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
        default_policy: None,
    }
}

impl Engine {
    pub(crate) fn continue_btw(&mut self, run: Id, text: String) -> Result<Id> {
        if self.btw_closing.contains(&run) {
            return Err(Error::InvalidTransition(
                "btw 正在释放，请稍后重试".into(),
            ));
        }
        self.check_btw_sources(run)?;
        if self.controls.contains_key(&run) {
            self.btw_pending.entry(run).or_default().push_back(text);
            return Ok(run);
        }
        self.resume_btw(run, text)
    }

    fn resume_btw(&mut self, previous: Id, text: String) -> Result<Id> {
        let run = previous;
        self.check_btw_sources(run)?;
        let mut domain = self
            .snapshot
            .subagents
            .remove(&run)
            .ok_or(Error::Cancelled)?;
        let run = self.id();
        domain.run = run;
        domain.parent_run = None;
        domain.drained = false;
        domain.agent.current = Some(domain.task);
        let (agent, task, max_steps) =
            (domain.agent.clone(), domain.task, domain.max_steps);
        self.snapshot.subagents.insert(run, domain);
        let session = self.snapshot.sessions.get_mut(&agent.session).unwrap();
        let mut message = Message::text("user", &text);
        message.run = Some(run);
        message.recorded_at_ms = Some(crate::now_ms());
        session.messages.push(message);
        session.context_revision += 1;
        let project = session.recovery.project.id.clone();
        let execution =
            self.snapshot.internal_executions.get_mut(&task).unwrap();
        execution.state = TaskState::Running;
        execution.result = None;
        execution.error = None;
        execution.attempts.push(run);
        let mut state = self.snapshot.runs[&previous].clone();
        state.id = run;
        state.state = RunState::Generating;
        state.text.clear();
        state.error = None;
        state.steps = 0;
        state.requests.clear();
        state.input_tokens = 0;
        state.output_tokens = 0;
        self.snapshot.runs.insert(run, state);
        self.snapshot.run_sessions.insert(run, agent.session);
        if let Some(queue) = self.btw_pending.remove(&previous) {
            self.btw_pending.insert(run, queue);
        }
        self.launch_subagent(
            run,
            agent,
            project,
            tokio_util::sync::CancellationToken::new(),
            max_steps,
        )?;
        self.child_answers.remove(&run);
        Ok(run)
    }

    pub(crate) fn close_btw(&mut self, run: Id) -> Result<Id> {
        let run = self
            .snapshot
            .run_sessions
            .get(&run)
            .and_then(|session| {
                self.snapshot
                    .subagents
                    .values()
                    .find(|domain| {
                        domain.read_only && domain.agent.session == *session
                    })
                    .map(|domain| domain.run)
            })
            .ok_or_else(|| Error::Unknown("btw".into()))?;
        if !self
            .snapshot
            .subagents
            .get(&run)
            .is_some_and(|domain| domain.read_only)
        {
            return Err(Error::Unknown("btw".into()));
        }
        self.btw_closing.insert(run);
        self.btw_pending.remove(&run);
        if let Some(control) = self.controls.get(&run) {
            control.cancel.cancel();
        } else {
            self.finish_btw(run);
        }
        Ok(run)
    }

    pub(crate) fn finish_btw(&mut self, run: Id) {
        if self.btw_closing.remove(&run) {
            if let Some(domain) = self.snapshot.subagents.remove(&run) {
                self.instruction_releases.insert(domain.agent.session);
                self.snapshot.sessions.remove(&domain.agent.session);
                self.snapshot.internal_executions.remove(&domain.task);
                let runs = self
                    .snapshot
                    .run_sessions
                    .iter()
                    .filter(|(_, session)| **session == domain.agent.session)
                    .map(|(run, _)| *run)
                    .collect::<Vec<_>>();
                for run in runs {
                    self.snapshot.runs.remove(&run);
                    self.snapshot.run_sessions.remove(&run);
                }
            }
            self.btw_pending.remove(&run);
            return;
        }
        if self
            .snapshot
            .runs
            .get(&run)
            .is_none_or(|run| run.state != RunState::Completed)
        {
            self.btw_pending.remove(&run);
            return;
        }
        let next = self
            .btw_pending
            .get_mut(&run)
            .and_then(|queue| queue.pop_front());
        if let Some(text) = next
            && let Err(error) = self.resume_btw(run, text.clone())
        {
            self.btw_pending.entry(run).or_default().push_front(text);
            self.snapshot
                .notices
                .push(format!("btw 续问失败：{error:?}"));
        }
    }

    pub(crate) fn verified_btw_read(&self, spec: &ToolSpec) -> bool {
        self.tools.verified_read(spec)
            || (spec.generation == 0 && special_read(spec))
    }
    pub(crate) fn check_btw_tool(
        &self,
        run: Id,
        spec: &ToolSpec,
    ) -> Result<()> {
        self.check_btw_sources(run)?;
        let Some(domain) = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
        else {
            return Ok(());
        };
        if !self.verified_btw_read(spec) && *spec != feedback_spec() {
            return Err(Error::PermissionDenied(
                "btw 仅授予核验读取工具".into(),
            ));
        }
        if let Some(parent) = domain.parent_run {
            let parent = self.controls.get(&parent).ok_or(Error::Cancelled)?;
            if parent.cancel.is_cancelled() || parent.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        let child = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if child.cancel.is_cancelled() || child.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn btw_parent(
        &mut self,
        run: Id,
        call: &ToolCall,
    ) -> Result<crate::runner::Authorization> {
        self.check_btw_sources(run)?;
        let domain = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
            .ok_or_else(|| {
                Error::PermissionDenied("btw.parent 仅属于隔离旁路".into())
            })?;
        let parent = domain.parent_run.map(|id| self.run_of(id)).transpose()?;
        let owner_id = domain
            .owner_agent
            .or_else(|| parent.map(|run| run.agent))
            .ok_or(Error::Cancelled)?;
        let owner = self.snapshot.subject(owner_id).ok_or(Error::Cancelled)?;
        let (agent, session, child) = (
            owner.id,
            domain.owner_session.unwrap_or(owner.session),
            domain.agent.id,
        );
        let state = parent
            .map_or_else(|| "Idle".into(), |run| format!("{:?}", run.state));
        let messages = self.btw_recent_messages(session)?;
        if let Some(text) = call.arguments["feedback"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            let id = self.id();
            self.snapshot.mail.push(Mail {
                id,
                from: child,
                to: agent,
                task: None,
                reply_to: None,
                text: format!("btw Run {run} 反馈：{text}"),
            });
            self.publish(EventKind::Changed);
        }
        Ok(crate::runner::Authorization::Special(json!({
            "agent": agent, "session": session,
            "state": state, "recent_messages_newest_first": messages,
        })))
    }

    /// 任一授权修订均回收旁路，后续可按新权限重新创建。
    pub(crate) fn cancel_btw_on_policy_change(&self) {
        for domain in self
            .snapshot
            .subagents
            .values()
            .filter(|domain| domain.read_only && !domain.drained)
        {
            if let Some(control) = self.controls.get(&domain.run) {
                control.cancel.cancel();
            }
        }
    }
}
