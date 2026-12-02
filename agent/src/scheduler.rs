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
        let agents = self.snapshot.agents.keys().copied().collect::<Vec<_>>();
        for id in agents {
            if self.controls.len() >= self.config.max_agents {
                break;
            }
            let agent = &self.snapshot.agents[&id];
            if agent.current.is_some() || !agent.enabled {
                continue;
            }
            let task = agent.queue.iter().copied().find(|id| {
                let Some(execution) = self.snapshot.execution(*id) else {
                    return false;
                };
                matches!(execution.state, TaskState::Queued | TaskState::Blocked)
                    && self.snapshot.tasks.get(id).is_none_or(|task| {
                        task.dependencies
                            .iter()
                            .all(|dep| self.snapshot.tasks[dep].state == TaskState::Completed)
                    })
            });
            let Some(task) = task else {
                continue;
            };
            // 有新任务才解析身份，再按真实身份核对任务级并发。
            let _ = self.resolve_agent_model(id);
            let agent = &self.snapshot.agents[&id];
            if self
                .snapshot
                .agents
                .values()
                .filter(|a| {
                    a.current.is_some() && a.model == agent.model && a.backend == agent.backend
                })
                .count()
                >= self.config.max_per_model
            {
                continue;
            }
            // 写角色在整个 Run 期间独占规范根，父子路径也不能与其他写入并发。
            let write = self.snapshot.roles[&agent.role].write;
            if self.snapshot.agents.values().any(|other| {
                other.current.is_some()
                    && (write || self.snapshot.roles[&other.role].write)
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
            let owner = self.snapshot.agents.get_mut(&agent).unwrap();
            owner.queue.retain(|id| *id != task);
            let task = self.snapshot.execution_mut(task).unwrap();
            task.state = TaskState::Failed;
            task.error = Some(error);
            task.revision += 1;
            self.publish(EventKind::Changed);
            return;
        }
        let id = self.id();
        let a = self.snapshot.agents[&agent].clone();
        self.snapshot.run_sessions.insert(id, a.session);
        let role = self.snapshot.roles[&a.role].clone();
        let subject = self.snapshot.execution_subject(task).unwrap();
        let t = self.snapshot.execution_mut(task).unwrap();
        t.state = TaskState::Running;
        t.revision += 1;
        t.attempts.push(id);
        let (lease, title) = (t.lease, t.title.clone());
        let mut message = Message::text("user", title);
        message.blocks = t.blocks.clone();
        let session = self.snapshot.sessions.get_mut(&a.session).unwrap();
        message.run = Some(id);
        message.recorded_at_ms = Some(crate::now_ms());
        session.messages.push(message);
        session.context_revision += 1;
        let owner = self.snapshot.agents.get_mut(&agent).unwrap();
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
            resource_project: self.snapshot.sessions[&a.session]
                .recovery
                .project
                .id
                .clone(),
            resource_lease: self.snapshot.runs[&id].lease,
            run: id,
            agent: a,
            task,
            client: self.client.clone(),
            tools: self.tools.clone(),
            tool_execution: self.config.tool_execution,
            max_steps: self
                .snapshot
                .tasks
                .get(&task)
                .map_or(self.config.max_steps, |task| {
                    task.budget
                        .max_model_requests
                        .and_then(|steps| usize::try_from(steps).ok())
                }),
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
            .instrument(tracing::info_span!("run", run = id, agent, task, lease)),
        );
        tokio::task::spawn_local(async move {
            if let Err(error) = task.await {
                let _ = supervisor
                    .tx
                    .send(Input::Worker(crate::runner::WorkerEvent::Done {
                        run: id,
                        result: Err(Error::Protocol(format!("worker panicked: {error}"))),
                    }))
                    .await;
            }
        });
    }
}
