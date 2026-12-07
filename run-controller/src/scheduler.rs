//! 单写者调度：依赖完成后才分配 Run，同时限制全局/单模型并发与写工作区重叠
use crate::coordinator::{Control, Engine, Input};
use crate::*;
use tracing::Instrument;

impl Engine {
    pub(crate) fn schedule(&mut self) {
        if self.client.application().cancellation().is_cancelled() {
            return;
        }
        if self.stopping {
            return;
        }
        self.schedule_task_reviews();
        self.schedule_task_integrations();
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for id in agents {
            if self.controls.len() >= self.config.max_agents {
                break;
            }
            let Some(agent) = self.snapshot.agents.get(&id) else {
                continue;
            };
            if agent.current.is_some() || !agent.enabled {
                continue;
            }
            let task = agent.queue.iter().copied().find(|id| {
                let Some(execution) = self.snapshot.execution(*id) else {
                    return false;
                };
                matches!(
                    execution.state,
                    TaskState::Queued | TaskState::Blocked
                ) && (!self.snapshot.tasks.contains_key(id)
                    || self.snapshot.task_ready(*id))
            });
            let Some(task) = task else {
                continue;
            };
            // 有新任务才解析身份，再按真实身份核对任务级并发。
            // 解析失败不阻止调度：真正的模型错误由 Run 自己上报，
            // 这里只记录原因，避免悄悄按过期身份计算并发。
            if let Err(error) = self.resolve_agent_model(id) {
                tracing::debug!(
                    event = "schedule_model_unresolved",
                    agent = id,
                    %error,
                    "调度前未能解析模型身份，按现有记录继续"
                );
            }
            let Some(agent) = self.snapshot.agents.get(&id) else {
                continue;
            };
            if self
                .snapshot
                .agents
                .values()
                .filter(|a| {
                    a.current.is_some()
                        && a.model == agent.model
                        && a.backend == agent.backend
                })
                .count()
                >= self.config.max_per_model
            {
                continue;
            }
            // 写角色在整个 Run 期间独占规范根，父子路径也不能与其他
            // 写入并发。角色缺失按“可能写入”处理，宁可少调度一次。
            let writes = |role: &str| {
                self.snapshot.roles.get(role).is_none_or(|role| role.write)
            };
            let write = writes(&agent.role);
            if self.snapshot.agents.values().any(|other| {
                other.current.is_some()
                    && (write || writes(&other.role))
                    && (agent.workspace.starts_with(&other.workspace)
                        || other.workspace.starts_with(&agent.workspace))
            }) {
                continue;
            }
            self.start_run(id, task);
        }
        let completed = self
            .snapshot
            .tasks
            .values()
            .filter(|t| t.state == TaskState::Completed)
            .map(|t| t.id)
            .collect::<std::collections::BTreeSet<_>>();
        for task in self.snapshot.tasks.values_mut() {
            if task.state == TaskState::Queued
                && !task.dependencies.iter().all(|id| completed.contains(id))
            {
                task.state = TaskState::Blocked;
            }
        }
    }
    fn start_run(&mut self, agent: Id, task: Id) {
        let ready = self.resolve_agent_model(agent).and_then(|()| {
            if self.snapshot.tasks.contains_key(&task) {
                self.task_model_ready(agent, None)
            } else {
                Ok(())
            }
        });
        if let Err(error) = ready {
            if let Some(owner) = self.snapshot.agents.get_mut(&agent) {
                owner.queue.retain(|id| *id != task);
            }
            if let Some(task) = self.snapshot.execution_mut(task) {
                task.state = TaskState::Failed;
                task.error = Some(error);
                task.revision += 1;
            }
            self.publish(EventKind::Changed);
            return;
        }
        let id = self.id();
        let Some(a) = self.snapshot.agents.get(&agent).cloned() else {
            return;
        };
        self.snapshot.run_sessions.insert(id, a.session);
        let Some(role) = self.snapshot.roles.get(&a.role).cloned() else {
            return;
        };
        let Some(subject) = self.snapshot.execution_subject(task) else {
            return;
        };
        let Some(t) = self.snapshot.execution_mut(task) else {
            return;
        };
        t.state = TaskState::Running;
        t.revision += 1;
        t.attempts.push(id);
        let (lease, mut title) = (t.lease, t.title.clone());
        let blocks = t.blocks.clone();
        if self
            .snapshot
            .task_metadata(task)
            .is_some_and(|m| m.integrating)
        {
            title.push_str("\n整合全部已验收子成果，对照原始目标与验收：\n");
            title.push_str(&self.snapshot.task_split_evidence(task));
        }
        let mut message = Message::text("user", title);
        message.blocks = blocks;
        let Some(session) = self.snapshot.sessions.get_mut(&a.session) else {
            return;
        };
        message.run = Some(id);
        message.recorded_at_ms = Some(crate::now_ms());
        session.messages.push(message);
        session.context_revision += 1;
        let ordinal = session.messages.len() - 1;
        self.collaboration_inserted(a.session, task, ordinal);
        let Some(owner) = self.snapshot.agents.get_mut(&agent) else {
            return;
        };
        owner.current = Some(task);
        owner.queue.retain(|t| *t != task);
        self.snapshot.runs.insert(
            id,
            Run {
                id,
                agent,
                task,
                subject,
                lease,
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
        let cancel = self.client.application().cancellation().child_token();
        let stop = tokio_util::sync::CancellationToken::new();
        self.controls.insert(
            id,
            Control {
                context_materialization: None,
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
        let worker = crate::runner::Worker {
            lease,
            subject,
            resource_project: self
                .snapshot
                .sessions
                .get(&a.session)
                .map_or_else(String::new, |session| {
                    session.recovery.project.id.clone()
                }),
            resource_lease: lease,
            run: id,
            agent: a,
            task,
            client: self.client.clone(),
            tools: self.tools.clone(),
            tool_execution: self.config.tool_execution,
            max_steps: self.snapshot.tasks.get(&task).map_or(
                self.config.max_steps,
                |task| {
                    task.budget
                        .max_model_requests
                        .and_then(|steps| usize::try_from(steps).ok())
                },
            ),
            cancel,
            stop,
        };
        self.publish(EventKind::Changed);
        tracing::info!(
            event = "run_started",
            run = id,
            agent,
            task,
            lease,
            "启动执行"
        );
        let supervisor = self.client.clone();
        let task = tokio::task::spawn_local(
            async move {
                worker.execute().await;
            }
            .instrument(tracing::info_span!(
                "run",
                run = id,
                agent,
                task,
                lease
            )),
        );
        tokio::task::spawn_local(async move {
            if let Err(error) = task.await {
                let _ = supervisor
                    .tx
                    .send(Input::Worker(crate::runner::WorkerEvent::Done {
                        run: id,
                        result: Err(Error::Protocol(format!(
                            "worker panicked: {error}"
                        ))),
                    }))
                    .await;
            }
        });
    }
}
