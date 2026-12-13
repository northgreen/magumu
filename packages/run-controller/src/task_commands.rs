//! 可信任务管理命令；结构变更先校验再原子发布。
use crate::coordinator::Engine;
use crate::dispatch::TaskDraft;
use crate::*;
use std::collections::BTreeSet;

fn invalid(message: &str) -> Error {
    Error::InvalidTransition(message.into())
}

impl Engine {
    pub(crate) fn task_command(&mut self, command: Command) -> Result<Id> {
        let id = match command {
            Command::AssignTask {
                task,
                agent,
                revision,
            } => {
                let t = self.check_revision(task, revision)?;
                if !matches!(
                    t.state,
                    TaskState::Unassigned
                        | TaskState::Paused
                        | TaskState::Blocked
                ) || self.task_has_control(task)
                {
                    return Err(invalid("任务需空闲后分配"));
                }
                self.check_agent(agent, task)?;
                let paused = t.state == TaskState::Paused
                    || self
                        .snapshot
                        .task_metadata(task)
                        .is_some_and(|metadata| metadata.paused);
                self.assign(task, agent);
                self.snapshot.task_metadata.entry(task).or_default().started =
                    false;
                if paused {
                    self.snapshot.tasks.get_mut(&task).unwrap().state =
                        TaskState::Paused;
                    self.snapshot
                        .task_metadata
                        .entry(task)
                        .or_default()
                        .paused = true;
                }
                task
            }
            Command::StartAssignedTask { task, revision } => {
                let t = self.check_revision(task, revision)?;
                if self.snapshot.task_metadata(task).is_none_or(|m| m.started) {
                    return Err(invalid("任务已经开始"));
                }
                if self.task_has_control(task)
                    || !matches!(
                        t.state,
                        TaskState::Queued | TaskState::Blocked
                    )
                {
                    return Err(invalid("任务当前状态禁止开始"));
                }
                let agent =
                    t.assigned.ok_or_else(|| invalid("任务尚未分配"))?;
                self.check_agent(agent, task)?;
                self.assign(task, agent);
                task
            }
            Command::SetTaskDependencies {
                task,
                revision,
                dependencies,
            } => {
                self.check_revision(task, revision)?;
                self.ensure_task_editable(task)?;
                self.validate_task_dependencies(task, &dependencies)?;
                self.snapshot.tasks.get_mut(&task).unwrap().dependencies =
                    dependencies;
                self.snapshot.tasks.get_mut(&task).unwrap().revision += 1;
                task
            }
            Command::SplitTask {
                task,
                revision,
                nodes,
            } => {
                self.check_revision(task, revision)?;
                self.split_task(task, nodes)?;
                task
            }
            Command::StopTask {
                task,
                revision,
                blocked,
                reason,
                evidence,
            } => {
                self.check_revision(task, revision)?;
                self.stop_task(task, blocked, reason, evidence, None)?;
                task
            }
            _ => return Err(invalid("未知任务管理命令")),
        };
        self.publish(EventKind::Changed);
        Ok(id)
    }

    fn task_has_control(&self, task: Id) -> bool {
        self.snapshot.tasks[&task]
            .attempts
            .iter()
            .any(|run| self.controls.contains_key(run))
    }

    fn ensure_task_editable(&self, task: Id) -> Result<()> {
        let t = &self.snapshot.tasks[&task];
        if self.task_has_control(task)
            || t.state.terminal()
            || t.completion.is_some()
        {
            return Err(invalid("任务需暂停并排空后编辑"));
        }
        Ok(())
    }

    fn validate_task_dependencies(&self, task: Id, deps: &[Id]) -> Result<()> {
        let unique: BTreeSet<_> = deps.iter().copied().collect();
        if unique.len() != deps.len() {
            return Err(invalid("前置依赖重复"));
        }
        let mut pending = deps.to_vec();
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if self.snapshot.task_scope_chain(id)?.contains(&task) {
                return Err(invalid("前置依赖形成环"));
            }
            if !seen.insert(id) {
                continue;
            }
            let t = self
                .snapshot
                .tasks
                .get(&id)
                .ok_or_else(|| invalid("前置任务缺失"))?;
            pending.extend(&t.dependencies);
            if let Some(m) = self.snapshot.task_metadata(id) {
                pending.extend(&m.split_children);
            }
        }
        Ok(())
    }

    fn split_task(
        &mut self,
        task: Id,
        nodes: Vec<TaskSplitNode>,
    ) -> Result<()> {
        let parent = self.snapshot.tasks[&task].clone();
        if parent.state.terminal()
            || parent.completion.is_some()
            || self.snapshot.task_metadata(task).is_some_and(|m| {
                !m.split_children.is_empty() || m.review_of.is_some()
            })
        {
            return Err(invalid("任务当前状态禁止拆分"));
        }
        validate_split(&nodes)?;
        for node in &nodes {
            if let Some(agent) = node.agent.or(parent.assigned) {
                self.check_agent(agent, task)?;
            }
        }
        let original = self.snapshot.clone();
        let result = self.insert_split(task, &parent, nodes);
        if result.is_err() {
            self.snapshot = original;
        }
        result?;
        // 运行中的原执行先排空；父节点仍保留整合执行权。
        if let Some(run) = parent.attempts.last()
            && let Some(control) = self.controls.get_mut(run)
        {
            control.cancel.cancel();
        }
        for agent in self.snapshot.agents.values_mut() {
            agent.queue.retain(|id| *id != task);
        }
        let t = self.snapshot.tasks.get_mut(&task).unwrap();
        t.state = TaskState::Blocked;
        t.revision += 1;
        Ok(())
    }

    fn insert_split(
        &mut self,
        task: Id,
        parent: &Task,
        nodes: Vec<TaskSplitNode>,
    ) -> Result<()> {
        let mut ids = Vec::new();
        for node in &nodes {
            ids.push(self.insert_task(TaskDraft {
                title: node.title.clone(),
                acceptance: node.acceptance.clone(),
                parent: Some(task),
                dependencies: vec![],
                budget: Some(TaskBudget::default()),
                blocks: vec![],
            })?);
        }
        for (index, node) in nodes.iter().enumerate() {
            let id = ids[index];
            let dependencies =
                node.dependencies.iter().map(|index| ids[*index]).collect();
            self.snapshot.tasks.get_mut(&id).unwrap().dependencies =
                dependencies;
            let m = self.snapshot.task_metadata.get_mut(&id).unwrap();
            m.split_parent = Some(task);
            m.coverage = node.coverage.clone();
            if let Some(agent) = node.agent.or(parent.assigned) {
                self.assign(id, agent);
            }
        }
        let m = self.snapshot.task_metadata.entry(task).or_default();
        m.shadow = Some(TaskShadow {
            executor: parent.assigned,
            authority: parent.authority.clone(),
            ceiling: parent.ceiling.clone(),
            handoff_ceilings: parent
                .handoff_ceilings
                .iter()
                .map(|(source, role)| TaskCeiling {
                    source: *source,
                    role: role.clone(),
                })
                .collect(),
            title: parent.title.clone(),
            acceptance: parent.acceptance.clone(),
            budget: parent.budget.clone(),
            usage: parent.usage.clone(),
            dependencies: parent.dependencies.clone(),
        });
        m.split_children = ids;
        Ok(())
    }

    pub(crate) fn stop_task(
        &mut self,
        task: Id,
        blocked: bool,
        reason: String,
        evidence: String,
        run: Option<Id>,
    ) -> Result<()> {
        if reason.trim().is_empty() {
            return Err(invalid("停止理由必填"));
        }
        let t = self
            .snapshot
            .tasks
            .get(&task)
            .ok_or_else(|| invalid("任务缺失"))?;
        if t.state.terminal() || t.completion.is_some() {
            return Err(invalid("任务已有终态或完成事实"));
        }
        let lease = t.lease;
        let active = t.attempts.last().copied();
        self.snapshot.task_metadata.entry(task).or_default().stop =
            Some(TaskStop {
                blocked,
                reason,
                evidence,
                run,
                lease,
            });
        if let Some(control) = active.and_then(|id| self.controls.get_mut(&id))
        {
            // Worker 工具调用自行退出；用户命令则取消并等待排空。
            if run.is_none() {
                control.cancel.cancel();
            }
        } else {
            self.snapshot.tasks.get_mut(&task).unwrap().state = if blocked {
                TaskState::Blocked
            } else {
                TaskState::Failed
            };
        }
        let m = self.snapshot.task_metadata.entry(task).or_default();
        m.started = false;
        self.snapshot.tasks.get_mut(&task).unwrap().revision += 1;
        Ok(())
    }

    pub(crate) fn schedule_task_integrations(&mut self) {
        let ready: Vec<_> = self
            .snapshot
            .task_metadata
            .iter()
            .filter(|(id, m)| {
                !m.integrating
                    && !self.snapshot.tasks[*id].state.terminal()
                    && !m.split_children.is_empty()
                    && self.snapshot.task_ready(**id)
                    && !self.task_has_control(**id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ready {
            if let Some(agent) = self.snapshot.tasks[&id].assigned
                && self.ensure_workspace_available(agent).is_ok()
            {
                self.snapshot
                    .task_metadata
                    .get_mut(&id)
                    .unwrap()
                    .integrating = true;
                self.assign(id, agent);
                self.publish(EventKind::Changed);
            }
        }
    }
}

fn validate_split(nodes: &[TaskSplitNode]) -> Result<()> {
    if nodes.is_empty() {
        return Err(invalid("拆分图为空"));
    }
    let mut done = BTreeSet::new();
    for (index, node) in nodes.iter().enumerate() {
        if node.title.trim().is_empty()
            || node.acceptance.trim().is_empty()
            || node.coverage.trim().is_empty()
            || node.dependencies.contains(&index)
            || node.dependencies.iter().any(|id| *id >= nodes.len())
            || node.dependencies.iter().collect::<BTreeSet<_>>().len()
                != node.dependencies.len()
        {
            return Err(invalid("子图目标、覆盖或依赖无效"));
        }
    }
    loop {
        let previous = done.len();
        for (index, node) in nodes.iter().enumerate() {
            if node.dependencies.iter().all(|dep| done.contains(dep)) {
                done.insert(index);
            }
        }
        if done.len() == nodes.len() {
            return Ok(());
        }
        if done.len() == previous {
            return Err(invalid("拆分图存在环"));
        }
    }
}
