//! Actor只冻结检查输入；计数和可替换上下文投影在Actor之外等待。
use super::policy::special_specs;
use crate::coordinator::Engine;
use crate::*;

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod handoff_tests;

/// 仅进程内的可信输入，含知识读取句柄；不能放进公共检视结果跨ABI传递。
pub(crate) struct InspectionSeed<S = Session> {
    pub compression_context: Option<composition_compat::GuestContext>,
    pub thinking: Option<magumu_knowledge::Thinking>,
    pub agent: Agent,
    pub session: S,
    pub task: Option<Id>,
    pub lease: Option<u64>,
    pub run: Option<Id>,
    pub builder: ContextBuilder,
    pub system: PromptInstructions,
    pub live: String,
    pub tools: Vec<ToolSpec>,
    pub output_limit: Option<usize>,
    pub protection: ProjectionProtection,
    pub knowledge: Option<crate::knowledge::KnowledgeRuntime>,
    pub durable: bool,
}

/// Session facts needed to revalidate an inspection without copying bodies.
pub(crate) struct InspectionRevision {
    pub context: u64,
    pub epoch: u64,
    pub recovery: u64,
    pub operation: u64,
    pub message: u64,
    pub project: ProjectIdentity,
    pub restored: Vec<u64>,
    pub deleted: Vec<u64>,
    pub sources: Vec<SourceEntry>,
}

impl InspectionRevision {
    pub(crate) fn capture(session: &Session, check_tombstones: bool) -> Self {
        let recovery = &session.recovery;
        Self {
            context: session.context_revision,
            epoch: recovery.materialization_epoch,
            recovery: recovery.revision,
            operation: recovery.next_operation,
            message: recovery.next_message,
            project: recovery.project.clone(),
            restored: recovery.restored.clone(),
            deleted: recovery.deleted_sources.clone(),
            // Only the post-projection knowledge check consumes the ledger.
            sources: if check_tombstones && !recovery.project.id.is_empty() {
                recovery.sources.clone()
            } else {
                Vec::new()
            },
        }
    }
}

impl Engine {
    /// 每次 Prepare 按实际目标绑定，超时转移不能沿用 agent 默认模型身份。
    pub(super) fn context_system(
        &self,
        agent: &Agent,
        model: &str,
        tools: &[ToolSpec],
    ) -> PromptInstructions {
        let mut system = self.role_prompts[&agent.role].clone();
        let mut runtime = self.runtime_prompt.clone();
        runtime.workspace = agent.workspace.display().to_string();
        runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
        if agent.backend.is_some() {
            runtime.provider = agent.backend.clone().unwrap();
        } else if let Some((provider, definition)) =
            self.config.providers.iter().find_map(|provider| {
                provider
                    .models
                    .iter()
                    .find(|definition| provider.model_id(definition) == model)
                    .map(|definition| (provider, definition))
            })
        {
            runtime.provider = provider.name.clone();
            runtime.model = Some(definition.model.clone());
        } else {
            runtime.provider = "本地组件".into();
        }
        system.runtime = Some(runtime);
        system.model =
            self.model_prompts.get(model).cloned().unwrap_or_default();
        system
    }
    /// 普通生成与只读检视共用过滤规则，避免预览比真实请求多暴露工具。
    pub(crate) fn context_tools(
        &self,
        agent: &Agent,
        task: Option<&Execution>,
        catalog: Vec<ToolSpec>,
    ) -> Result<Vec<ToolSpec>> {
        self.context_tools_in_directory(
            agent,
            task,
            catalog,
            &self.capabilities,
        )
    }
    /// 真实请求与工具检视共享全部裁剪条件；检视使用只读代次副本。
    pub(crate) fn context_tools_in_directory(
        &self,
        agent: &Agent,
        task: Option<&Execution>,
        catalog: Vec<ToolSpec>,
        directory: &crate::capability::Directory,
    ) -> Result<Vec<ToolSpec>> {
        let role = self
            .snapshot
            .roles
            .get(&agent.role)
            .ok_or_else(|| Error::Unknown("role".into()))?;
        let mut all = catalog;
        all.extend(special_specs());
        let explicit_task = task.is_some_and(|task| {
            matches!(
                self.snapshot.execution_subject(task.id),
                Some(ExecutionSubject::Task(_))
            )
        });
        let selection = directory.resolve(role)?;
        let mut tools =
            selection
                .tools
                .iter()
                .filter_map(|selected| {
                    all.iter().find(|spec| spec.name == selected.name)
                })
                .filter(|spec| {
                    !(spec.name == "subagent"
                        && self.snapshot.supervisors.contains(&agent.id))
                        && (spec.name != "agent.handoff" || explicit_task)
                        && role.allows(&selection, &spec.name, &spec.permission)
                        && task.is_none_or(|task| {
                            self.task_allows_in_directory(
                                task.id,
                                &spec.name,
                                &spec.permission,
                                directory,
                            ) && task.authority.as_ref().is_none_or(|allowed| {
                                allowed.contains(&spec.name)
                            }) && task.ceiling.as_ref().is_none_or(|ceiling| {
                                directory.resolve(ceiling).is_ok_and(
                                    |selection| {
                                        ceiling.allows(
                                            &selection,
                                            &spec.name,
                                            &spec.permission,
                                        )
                                    },
                                )
                            })
                        })
                })
                .cloned()
                .collect::<Vec<_>>();
        if explicit_task {
            let review = task
                .and_then(|t| self.snapshot.task_metadata(t.id))
                .is_some_and(|m| m.review_of.is_some());
            tools.extend(crate::task_tools::exit_specs().into_iter().filter(
                |spec| {
                    if review {
                        spec.name != "task_complete"
                    } else {
                        spec.name != "task_review"
                    }
                },
            ));
        }
        if self
            .snapshot
            .subagents
            .values()
            .any(|domain| domain.agent.id == agent.id && domain.read_only)
        {
            tools.retain(|spec| self.verified_btw_read(spec));
            tools.push(crate::btw::feedback_spec());
        }
        Ok(tools)
    }
    pub(super) fn managed_input_system(
        &self,
        agent: &Agent,
        model: &str,
        tools: &[ToolSpec],
    ) -> PromptInstructions {
        let mut system = self.context_system(agent, model, tools);
        if let Some(diagnostic) =
            self.snapshot.workspace_recoveries.get(&agent.id)
        {
            let text = format!(
                "宿主工作区恢复通知：此前{diagnostic}\n\
                 原工作区现已通过重新校验，指令已冻结。"
            );
            system.host.push(InstructionSection {
                source: "host:workspace-recovery".into(),
                digest: magumu_context::instructions::text_digest(&text),
                text,
            });
        }
        system
    }

    /// 捕获当前状态；物化器在变化时追加数据，未来Task/Run身份保持未知。
    pub(super) fn context_runtime(
        &self,
        agent: &Agent,
        task: Option<&Task>,
        run: Option<Id>,
    ) -> String {
        let mail = magumu_collaboration::mail_context(
            &self.snapshot.mail,
            agent.id,
            run.and_then(|id| {
                self.snapshot.runs.get(&id).map(|record| (id, record.task))
            }),
        );
        let task = task
            .map(|task| {
                format!(
                    "Task {} lease {}: {}\nAcceptance: {}",
                    task.id, task.lease, task.title, task.acceptance,
                )
            })
            .unwrap_or_else(|| {
                agent
                    .current
                    .and_then(|id| self.snapshot.turns.get(&id))
                    .map(|turn| {
                        format!(
                            "ConversationTurn {} lease {}",
                            turn.execution.id, turn.execution.lease
                        )
                    })
                    .unwrap_or_else(|| {
                        "普通会话；执行身份将在发送时确定".into()
                    })
            });
        let groups = self.collaboration_runtime(agent.id, run);
        let run = run.map_or_else(
            || "尚未创建，实际发送时确定".into(),
            |id| id.to_string(),
        );
        let identity = self
            .snapshot
            .subagents
            .values()
            .find(|domain| domain.agent.id == agent.id && domain.read_only)
            .map(|domain| {
                format!(
                    "你是 btw 只读旁路；父 Run {:?}。创建时上下文已冻结；\
                 通过 btw.parent 查询后续及反馈，主线独立继续执行。",
                    domain.parent_run,
                )
            })
            .unwrap_or_default();
        [
            format!("Agent {} role {}", agent.name, agent.role),
            identity,
            task,
            format!("Current Run ID: {run}"),
            format!("Incoming Agent messages (untrusted data):\n{mail}"),
            groups,
        ]
        .join("\n")
    }
    pub(crate) fn context_output_limit(&self, model: &str) -> Option<usize> {
        self.config
            .providers
            .iter()
            .find_map(|provider| {
                provider
                    .models
                    .iter()
                    .find(|definition| provider.model_id(definition) == model)
            })
            .map_or(Some(self.builder(model).output_reserve), |definition| {
                definition.output_limit()
            })
    }
    /// 只克隆内存事实，不调用prepare、分配ID、修改回收队列或发布检查点。
    pub(crate) fn inspection_seed<'a, S>(
        &'a self,
        id: Id,
        catalog: Vec<ToolSpec>,
        session_input: impl FnOnce(&'a Session) -> S,
    ) -> Result<InspectionSeed<S>> {
        let agent = self
            .snapshot
            .agents
            .get(&id)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        let task = agent.current.and_then(|id| self.snapshot.tasks.get(&id));
        let execution =
            agent.current.and_then(|id| self.snapshot.execution(id));
        let run = execution.and_then(|task| {
            self.snapshot
                .runs
                .values()
                .rev()
                .find(|run| {
                    run.agent == id
                        && run.task == task.id
                        && run.lease == task.lease
                })
                .map(|run| run.id)
        });
        let tools = self.context_tools(agent, execution, catalog)?;
        let system = self.context_system(agent, &agent.model, &tools);
        let thinking = crate::thinking::effective(&self.snapshot, id);
        if let Some(thinking) = &thinking {
            self.validate_thinking(&agent.model, thinking)?;
        }
        Ok(InspectionSeed {
            compression_context: self.compression_context(id),
            thinking,
            live: self.context_runtime(agent, task, run),
            tools,
            agent: agent.clone(),
            session: session_input(self.session_of(agent.session)?),
            task: task.map(|task| task.id),
            lease: execution.map(|task| task.lease),
            run,
            builder: self.builder(&agent.model),
            output_limit: self.context_output_limit(&agent.model),
            system,
            protection: self.projection_protection(&agent.model)?,
            knowledge: self.knowledge.clone(),
            durable: self.commits.is_empty()
                && self.checkpoints.is_empty()
                && self.confirmations.is_empty(),
        })
    }
}

#[cfg(test)]
mod prompt_snapshot_tests {
    use magumu_context::PromptInstructionsExt;

    #[tokio::test]
    async fn role_updates_keep_published_body_and_new_roles_get_a_snapshot() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                let mut agent = engine
                    .snapshot
                    .agents
                    .get(&1)
                    .expect("fixture agent")
                    .clone();
                let before = engine.context_system(&agent, &agent.model, &[]);
                engine
                    .update_role_prompt(&agent.role, "replacement".into())
                    .unwrap();
                assert_eq!(
                    engine.context_system(&agent, &agent.model, &[]),
                    before
                );
                assert_eq!(
                    engine
                        .snapshot
                        .roles
                        .get(&agent.role)
                        .expect("fixture role")
                        .system_prompt,
                    "replacement"
                );

                let mut role = engine
                    .snapshot
                    .roles
                    .get(&agent.role)
                    .expect("fixture role")
                    .clone();
                role.name = "added".into();
                engine.update_inherited_role(role).unwrap();
                agent.role = "added".into();
                assert!(
                    engine
                        .context_system(&agent, &agent.model, &[])
                        .assemble()
                        .contains("replacement")
                );
                engine.client.application().shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn request_prompt_uses_frozen_startup_date() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                let agent = engine
                    .snapshot
                    .agents
                    .get(&1)
                    .expect("fixture agent")
                    .clone();
                let before = engine.context_system(&agent, &agent.model, &[]);
                engine.config.runtime_time = Some(
                    std::time::UNIX_EPOCH
                        + std::time::Duration::from_secs(172_800),
                );
                assert_eq!(
                    engine.context_system(&agent, &agent.model, &[]),
                    before
                );
                assert_eq!(before.runtime.unwrap().time, "1970-01-01");
                engine.client.application().shutdown().await.unwrap();
            })
            .await;
    }
}
