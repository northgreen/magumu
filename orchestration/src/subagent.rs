//! 父 Run 拥有的临时执行域，复用同一 Actor、Worker、core 权限及预算。
use crate::coordinator::{Control, Engine};
use crate::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// 严格的内部任务限制，零值在启动边界拒绝。
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(rename = "SubagentSettings")]
pub struct Settings {
    /// 每个根 Run 累计接受的内部任务上限，包含已结束任务。
    #[schemars(range(min = 1, max = 1024))]
    pub max_tasks: usize,
    /// 所有父 Run 共享的子任务并发上限。
    #[schemars(range(min = 1, max = 64))]
    pub max_concurrent: usize,
    /// 从全局 Run 为零开始计算的嵌套上限。
    #[schemars(range(min = 1, max = 16))]
    pub max_depth: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            max_tasks: 32,
            max_concurrent: 4,
            max_depth: 4,
        }
    }
}
impl Settings {
    pub(crate) fn validate(&self) -> Result<()> {
        if !(1..=64).contains(&self.max_concurrent)
            || !(1..=16).contains(&self.max_depth)
            || !(1..=1024).contains(&self.max_tasks)
        {
            return Err(Error::Configuration(
                "subagents 并发须为 1..64，深度 1..16，累计任务 1..1024".into(),
            ));
        }
        Ok(())
    }
}

/// 可检视的内部执行域；全局调度只覆盖显式任务，恢复只保留事实。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Domain {
    /// btw 只读上限由执行层永久收紧。
    #[serde(default)]
    pub read_only: bool,
    /// btw 创建时冻结的父来源；与子会话同 ordinal 对应。
    #[serde(default)]
    pub parent_sources: Vec<SourceRef>,
    /// 当前域的模型轮次数上限；子域只能收紧。
    pub max_steps: Option<usize>,
    /// 拥有该域的精确父 Run；空闲会话旁路独立运行。
    pub parent_run: Option<Id>,
    /// 可信旁路绑定的会话主体；旧快照沿父 Run 解析。
    #[serde(default)]
    pub owner_agent: Option<Id>,
    /// 旁路创建时固定的源会话，保留清理会话后的来源身份。
    #[serde(default)]
    pub owner_session: Option<Id>,
    /// 独立子 Run。
    pub run: Id,
    /// 独立任务。
    pub task: Id,
    /// 子主体不进入全局 agents 目录。
    pub agent: Agent,
    /// 从父级累加的嵌套深度。
    pub depth: usize,
    /// 已等待资源真实排空。
    pub drained: bool,
}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: "subagent".into(),
        description: "在当前 Run 内执行独立子任务并等待结果；显式选择角色、模型与父工具子集，受父权限、费用与嵌套限制。".into(),
        input: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "role": {"type": "string"},
                "model": {"type": "string"},
                "tools": {"type": "array", "items": {"type": "string"}},
                "max_steps": {"type": ["integer", "null"], "minimum": 1},
                "prompt": {"type": "string", "minLength": 1}
            },
            "required": ["role", "model", "tools", "prompt"],
            "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Manage,
        parallel: true,
        default_policy: None,
    }
}

impl Snapshot {
    pub(crate) fn validate_domains(&self) -> Result<()> {
        let mut identities = std::collections::BTreeSet::new();
        for (id, domain) in &self.subagents {
            let valid = *id == domain.run
                && (domain.parent_run.is_some()
                    || (domain.read_only
                        && domain
                            .owner_agent
                            .is_some_and(|id| self.agents.contains_key(&id))))
                && !self.agents.contains_key(&domain.agent.id)
                && identities.insert(domain.agent.id)
                && self.sessions.contains_key(&domain.agent.session)
                && self.runs.get(id).is_some_and(|run| {
                    run.task == domain.task && run.agent == domain.agent.id
                })
                && self
                    .internal_executions
                    .get(&domain.task)
                    .is_some_and(|task| task.assigned == Some(domain.agent.id));
            if !valid {
                return Err(Error::Configuration(
                    "内部子域恢复身份或父级绑定无效".into(),
                ));
            }
            if domain.read_only {
                crate::btw_snapshot::validate_mapping(self, domain)?;
            }
            let mut seen = std::collections::BTreeSet::new();
            let mut current = *id;
            let mut depth = 0;
            while let Some(ancestor) = self.subagents.get(&current) {
                if !seen.insert(current) {
                    return Err(Error::Configuration(
                        "内部子域父链存在环".into(),
                    ));
                }
                depth += 1;
                let Some(parent) = ancestor.parent_run else {
                    break;
                };
                current = parent;
            }
            if depth != domain.depth {
                return Err(Error::Configuration(
                    "内部子域恢复深度无效".into(),
                ));
            }
        }
        Ok(())
    }

    /// 全局或内部主体的统一只读身份解析；不会扩大全局目录。
    pub fn subject(&self, id: Id) -> Option<&Agent> {
        self.agents.get(&id).or_else(|| {
            self.subagents
                .values()
                .find(|domain| domain.agent.id == id)
                .map(|domain| &domain.agent)
        })
    }
}

/// 已在 Actor 边界解析且通过父级准入的内部执行候选。
pub(crate) struct Candidate {
    owner: Agent,
    role: Role,
    model: String,
    tools: Vec<String>,
    prompt: String,
    depth: usize,
    max_steps: Option<usize>,
    read_only: bool,
}

impl Engine {
    pub(crate) fn start_subagent(
        &mut self,
        parent_run: Id,
        call: &ToolCall,
    ) -> Result<crate::runner::Authorization> {
        let owner = self.run_of(parent_run)?.agent;
        let candidate = self.prepare_subagent(Some(parent_run), owner, call)?;
        self.spawn_subagent(Some(parent_run), candidate)
            .map(|(_, answer)| answer)
    }

    fn prepare_subagent(
        &self,
        parent_run: Option<Id>,
        owner: Id,
        call: &ToolCall,
    ) -> Result<Candidate> {
        let owner = self
            .snapshot
            .subject(owner)
            .ok_or(Error::Cancelled)?
            .clone();
        let parent_tools = match parent_run {
            Some(run) => self.run_of(run)?.tools.clone(),
            None => {
                self.context_tools(&owner, None, self.snapshot.catalog.clone())?
            }
        };
        if self.snapshot.supervisors.contains(&owner.id) {
            return Err(Error::PermissionDenied(
                "主管身份禁止内部 subagent".into(),
            ));
        }
        let depth = parent_run
            .and_then(|id| self.snapshot.subagents.get(&id))
            .map_or(1, |d| d.depth + 1);
        let root = parent_run.map(|run| self.subagent_root(run));
        let accepted = self
            .snapshot
            .subagents
            .values()
            .filter(|domain| {
                root.is_some_and(|root| self.subagent_root(domain.run) == root)
            })
            .count();
        if depth > self.config.subagents.max_depth
            || accepted >= self.config.subagents.max_tasks
            || self.controls.len() >= self.config.max_agents
            || self
                .snapshot
                .subagents
                .values()
                .filter(|d| !d.drained)
                .count()
                >= self.config.subagents.max_concurrent
        {
            return Err(Error::InvalidTransition(
                "内部子任务并发或深度达到上限".into(),
            ));
        }
        let role_name = call.arguments["role"]
            .as_str()
            .ok_or_else(|| Error::InvalidArguments("role".into()))?;
        let role = self
            .snapshot
            .roles
            .get(role_name)
            .ok_or_else(|| Error::Unknown("role".into()))?
            .clone();
        let model = call.arguments["model"]
            .as_str()
            .ok_or_else(|| Error::InvalidArguments("model".into()))?
            .to_owned();
        if !self.models.contains_key(&model) {
            return Err(Error::Unknown("subagent model".into()));
        }
        let model_runs = self
            .controls
            .keys()
            .filter(|id| {
                self.snapshot
                    .runs
                    .get(id)
                    .and_then(|run| self.snapshot.subject(run.agent))
                    .is_some_and(|agent| agent.model == model)
            })
            .count();
        if model_runs >= self.config.max_per_model {
            return Err(Error::InvalidTransition(
                "子任务达到单模型任务上限".into(),
            ));
        }
        let tools: Vec<String> =
            serde_json::from_value(call.arguments["tools"].clone())?;
        if tools.iter().any(|name| {
            matches!(
                name.as_str(),
                "agent.create" | "agent.delegate" | "agent.handoff"
            ) || !parent_tools.iter().any(|s| &s.name == name)
                || !self
                    .capabilities
                    .resolve(&role)
                    .is_ok_and(|s| s.contains(name))
        }) {
            return Err(Error::PermissionDenied(
                "子任务工具须为父冻结工具与所选角色的交集".into(),
            ));
        }
        let ceiling = parent_run
            .and_then(|id| self.snapshot.subagents.get(&id))
            .map_or(self.config.max_steps, |domain| domain.max_steps);
        let max_steps = match call.arguments.get("max_steps") {
            None | Some(serde_json::Value::Null) => ceiling,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| {
                        *n > 0 && ceiling.is_none_or(|limit| *n <= limit)
                    })
                    .ok_or_else(|| {
                        Error::InvalidArguments(
                            "子任务 max_steps 须为正整数且沿父级收紧".into(),
                        )
                    })?,
            ),
        };
        let prompt = call.arguments["prompt"]
            .as_str()
            .filter(|text| !text.trim().is_empty() && text.len() <= 2_097_152)
            .ok_or_else(|| {
                Error::InvalidArguments("子任务需要 1..2MiB 正文".into())
            })?
            .to_owned();
        Ok(Candidate {
            read_only: false,
            owner,
            role,
            model,
            tools,
            prompt,
            depth,
            max_steps,
        })
    }

    fn spawn_subagent(
        &mut self,
        parent_run: Option<Id>,
        candidate: Candidate,
    ) -> Result<(Id, crate::runner::Authorization)> {
        let Candidate {
            owner,
            role,
            model,
            tools,
            prompt,
            depth,
            max_steps,
            read_only,
        } = candidate;
        let cancel = match parent_run {
            Some(parent) => self
                .controls
                .get(&parent)
                .ok_or(Error::Cancelled)?
                .cancel
                .child_token(),
            None => CancellationToken::new(),
        };
        let mut parent_role = self.role_of(&owner.role)?.clone();
        if read_only {
            parent_role.tools = tools.clone();
            parent_role.capabilities.clear();
            parent_role.write = false;
            parent_role.execute = false;
            parent_role.manage = false;
        }
        let session = self.id();
        let agent = self.id();
        let task = self.id();
        let run = self.id();
        let parent = self.session_of(owner.session)?;
        let project = parent.recovery.project.clone();
        let parent_summaries = parent.summaries.clone();
        let parent_revision = parent.context_revision;
        let parent_sources = if read_only {
            parent
                .recovery
                .sources
                .iter()
                .map(|entry| entry.reference.clone())
                .collect()
        } else {
            vec![]
        };
        let parent_recovery = if read_only {
            Some(crate::btw_snapshot::fork_recovery(parent, session)?)
        } else {
            None
        };
        let mut messages = if read_only {
            parent.messages.clone()
        } else {
            vec![]
        };
        let mut message = Message::text("user", &prompt);
        message.run = Some(run);
        message.recorded_at_ms = Some(crate::now_ms());
        messages.push(message);
        let mut snapshot_session = Session {
            id: session,
            recovery: RecoveryState {
                project: project.clone(),
                ..Default::default()
            },
            messages,
            summaries: vec![],
            context_tokens: 0,
            context_revision: 1,
        };
        if let Some(recovery) = parent_recovery {
            snapshot_session.summaries = parent_summaries;
            snapshot_session.recovery = recovery;
            snapshot_session.context_revision = parent_revision + 1;
        }
        self.snapshot.sessions.insert(session, snapshot_session);
        let child = Agent {
            id: agent,
            name: format!(
                "{}:{run}",
                if read_only { "btw" } else { "subagent" }
            ),
            role: role.name.clone(),
            model,
            workspace: owner.workspace.clone(),
            session,
            current: Some(task),
            queue: vec![],
            revision: 0,
            enabled: false,
            backend: None,
        };
        self.snapshot.internal_executions.insert(
            task,
            Execution {
                id: task,
                title: prompt,
                assigned: Some(agent),
                state: TaskState::Running,
                revision: 0,
                lease: 1,
                attempts: vec![run],
                result: None,
                error: None,
                authority: Some(tools),
                ceiling: Some(parent_role),
                handoff_ceilings: Default::default(),
                blocks: vec![],
            },
        );
        self.snapshot.runs.insert(
            run,
            Run {
                id: run,
                agent,
                task,
                subject: ExecutionSubject::Subagent(task),
                lease: 1,
                state: RunState::Generating,
                prompt: role.system_prompt,
                tools: vec![],
                text: String::new(),
                error: None,
                steps: 0,
                input_tokens: 0,
                output_tokens: 0,
                requests: vec![],
            },
        );
        self.snapshot.run_sessions.insert(run, session);
        self.snapshot.subagents.insert(
            run,
            Domain {
                read_only,
                parent_sources,
                max_steps,
                parent_run,
                owner_agent: read_only.then_some(owner.id),
                owner_session: read_only.then_some(owner.session),
                run,
                task,
                agent: child.clone(),
                depth,
                drained: false,
            },
        );
        self.launch_subagent(run, child, project.id, cancel, max_steps)
    }

    pub(crate) fn launch_subagent(
        &mut self,
        run: Id,
        child: Agent,
        project: String,
        cancel: CancellationToken,
        max_steps: Option<usize>,
    ) -> Result<(Id, crate::runner::Authorization)> {
        let task = self.snapshot.subagents[&run].task;
        let stop = CancellationToken::new();
        self.controls.insert(
            run,
            Control {
                request: None,
                input_closed: false,
                completion: None,
                generations: Default::default(),
                selection: Default::default(),
                cancel: cancel.clone(),
                stop: stop.clone(),
                pause: false,
                handoff: None,
                knowledge_visible: vec![],
            },
        );
        let (reply, answer) = oneshot::channel();
        self.child_answers.insert(run, reply);
        let worker = crate::runner::Worker {
            lease: 1,
            subject: ExecutionSubject::Subagent(task),
            resource_project: project,
            resource_lease: 1,
            run,
            agent: child,
            task,
            client: self.client.clone(),
            tools: self.tools.clone(),
            tool_execution: self.config.tool_execution,
            max_steps,
            cancel,
            stop,
        };
        let client = self.client.clone();
        let execution = tokio::task::spawn_local(worker.execute());
        tokio::task::spawn_local(async move {
            if execution.await.is_err() {
                let _ = client
                    .tx
                    .send(crate::coordinator::Input::Worker(
                        crate::runner::WorkerEvent::Done {
                            run,
                            result: Err(Error::Protocol(
                                "内部 Worker 异常退出".into(),
                            )),
                        },
                    ))
                    .await;
            }
        });
        self.publish(EventKind::Changed);
        Ok((run, crate::runner::Authorization::Pending(answer)))
    }

    /// 可信用户入口：从会话快照启动只读旁路，活动父 Run 沿用取消链。
    pub(crate) fn start_btw(
        &mut self,
        agent: Id,
        prompt: String,
    ) -> Result<Id> {
        if !self.config.btw.enabled {
            return Err(Error::ToolUnavailable("btw".into()));
        }
        let session = self.agent_of(agent)?.session;
        if prompt.trim().is_empty() || prompt.len() > 2_097_152 {
            return Err(Error::InvalidArguments(
                "btw 需要 1..2MiB 正文".into(),
            ));
        }
        if let Some(run) = self
            .snapshot
            .subagents
            .values()
            .find(|domain| {
                domain.read_only
                    && domain.owner_agent == Some(agent)
                    && domain.owner_session == Some(session)
            })
            .map(|domain| domain.run)
        {
            return self.continue_btw(run, prompt);
        }
        let parent = self.active_input_run(agent);
        let state = self
            .snapshot
            .sessions
            .get_mut(&session)
            .ok_or(Error::Cancelled)?;
        state
            .recovery
            .synchronize(session, &state.messages)
            .map_err(|error| {
                Error::Protocol(format!("btw snapshot: {error:?}"))
            })?;
        let owner = self.agent_of(agent)?;
        let available = match parent {
            Some(run) => self.run_of(run)?.tools.clone(),
            None => {
                self.context_tools(owner, None, self.snapshot.catalog.clone())?
            }
        };
        let tools = available
            .iter()
            .filter(|spec| self.verified_btw_read(spec))
            .map(|spec| spec.name.clone())
            .collect::<Vec<_>>();
        let call = ToolCall {
            id: "trusted-btw".into(),
            name: "subagent".into(),
            arguments: json!({
                "role": owner.role, "model": owner.model,
                "tools": tools, "prompt": prompt,
            }),
        };
        let mut candidate = self.prepare_subagent(parent, agent, &call)?;
        candidate.read_only = true;
        let (run, _) = self.spawn_subagent(parent, candidate)?;
        self.child_answers.remove(&run);
        Ok(run)
    }

    fn subagent_root(&self, mut run: Id) -> Id {
        while let Some(domain) = self.snapshot.subagents.get(&run) {
            let Some(parent) = domain.parent_run else {
                break;
            };
            run = parent;
        }
        run
    }
}
