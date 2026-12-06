//! 群任务只关联原Task目录，复用任务预算、租约和显式开始操作。
use crate::collaboration::{Principal, TaskLink, TaskOperation};
use crate::coordinator::Engine;
use crate::dispatch::TaskDraft;
use crate::*;
use serde_json::{Value, json};

impl Snapshot {
    /// 委派或拆分子Task沿原父链保留所属群的来源约束。
    pub(crate) fn collaboration_task_link(
        &self,
        mut task: Id,
    ) -> Option<&TaskLink> {
        let mut seen = std::collections::BTreeSet::new();
        while seen.insert(task) {
            if let Some(link) = self
                .collaboration
                .tasks
                .iter()
                .find(|link| link.task == task)
            {
                return Some(link);
            }
            task = self.tasks.get(&task)?.parent?;
        }
        None
    }
    /// 恢复只接受同群消息、原Task及真实创建Run共同构成的关联。
    pub(crate) fn validate_collaboration_tasks(&self) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for link in &self.collaboration.tasks {
            let source_valid =
                self.collaboration.messages.iter().any(|message| {
                    message.group == link.group && message.id == link.source
                });
            let task = self.tasks.get(&link.task).ok_or_else(|| {
                Error::Configuration("群任务关联缺少原Task".into())
            })?;
            let author_valid = match link.author {
                Principal::User => true,
                Principal::Agent { agent, run } => {
                    self.runs.get(&run).is_some_and(|run| {
                        run.agent == agent
                            && run.task < link.task
                            && self.execution(run.task).is_some()
                    }) && self.subject(agent).is_some()
                        && task.authority.is_some()
                        && task.ceiling.is_some()
                        && self.task_metadata(task.id).is_some_and(|metadata| {
                            metadata.creator == Some(agent)
                        })
                }
            };
            let reviewer_valid = link.reviewer.is_none_or(|reviewer| {
                self.subject(reviewer).is_some()
                    && task.assigned != Some(reviewer)
            });
            if !seen.insert(link.task)
                || !source_valid
                || !author_valid
                || !reviewer_valid
            {
                return Err(Error::Configuration(
                    "群任务关联的来源、唯一性或创建授权失配".into(),
                ));
            }
            for dependency in &task.dependencies {
                if !self.collaboration.tasks.iter().any(|candidate| {
                    candidate.group == link.group
                        && candidate.task == *dependency
                }) {
                    return Err(Error::Configuration("群任务依赖跨群".into()));
                }
            }
        }
        Ok(())
    }
}

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn collaboration_create_task(
        &mut self,
        author: Principal,
        group: Id,
        source: Id,
        title: String,
        acceptance: String,
        budget: TaskBudget,
        dependencies: Vec<Id>,
        assignee: Option<Id>,
        reviewer: Option<Id>,
        start: bool,
    ) -> Result<Value> {
        self.snapshot
            .collaboration
            .require_manager(group, &author)?;
        let origin = self
            .snapshot
            .collaboration
            .messages
            .iter()
            .find(|message| message.id == source && message.group == group)
            .ok_or(collaboration::Failure::UnknownMessage { message: source })?
            .clone();
        if start && assignee.is_none() {
            return Err(Error::InvalidArguments(
                "开始任务需要明确执行者".into(),
            ));
        }
        if title.trim().is_empty() || acceptance.trim().is_empty() {
            return Err(Error::InvalidArguments(
                "群任务需要正文和验收条件".into(),
            ));
        }
        if let Some(agent) = assignee {
            self.collaboration_task_member(group, agent)?;
        }
        if let Some(agent) = reviewer {
            self.collaboration_task_member(group, agent)?;
            if Some(agent) == assignee {
                return Err(Error::InvalidArguments(
                    "群任务执行者和独立审查者须不同".into(),
                ));
            }
        }
        for dependency in &dependencies {
            if !self
                .snapshot
                .collaboration
                .tasks
                .iter()
                .any(|link| link.group == group && link.task == *dependency)
            {
                return Err(Error::PermissionDenied(
                    "依赖任务须属于当前群".into(),
                ));
            }
        }
        crate::attachments::validate_blocks(&origin.blocks)?;
        let budget = budget.freeze(self.config.max_steps)?;
        let source_run = match author {
            Principal::Agent { agent, run } => {
                let record = self.run_of(run)?;
                if record.agent != agent || !self.controls.contains_key(&run) {
                    return Err(Error::Cancelled);
                }
                Some(record.clone())
            }
            Principal::User => None,
        };
        let ceiling = if let Some(run) = &source_run {
            let agent = self.agent_of(run.agent)?;
            let mut ceiling = self.role_of(&agent.role)?.clone();
            ceiling.tools = self
                .capabilities
                .resolve(&ceiling)?
                .names()
                .into_iter()
                .filter(|tool| {
                    self.snapshot
                        .execution(run.task)
                        .and_then(|task| task.authority.as_ref())
                        .is_none_or(|allowed| allowed.contains(tool))
                })
                .collect();
            ceiling.capabilities.clear();
            if let Some(parent) = self
                .snapshot
                .execution(run.task)
                .and_then(|task| task.ceiling.as_ref())
            {
                ceiling.write &= parent.write;
                ceiling.execute &= parent.execute;
                ceiling.manage &= parent.manage;
                ceiling.confirm_write |= parent.confirm_write;
                ceiling.tools.retain(|tool| parent.tools.contains(tool));
            }
            Some(ceiling)
        } else {
            None
        };
        let task = self.insert_task(TaskDraft {
            title,
            acceptance,
            dependencies,
            parent: source_run.as_ref().and_then(|run| {
                self.snapshot
                    .tasks
                    .contains_key(&run.task)
                    .then_some(run.task)
            }),
            budget: Some(budget),
            blocks: origin.blocks,
        })?;
        if let Some(run) = source_run {
            let ceiling = ceiling.unwrap();
            let record = self.snapshot.tasks.get_mut(&task).unwrap();
            record.authority = Some(ceiling.tools.clone());
            record.ceiling = Some(ceiling.clone());
            self.snapshot.task_metadata.get_mut(&task).unwrap().creator =
                Some(run.agent);
        }
        let sequence = self.snapshot.sequence;
        let checkpoints = self.checkpoints.len();
        let outgoing = self.outgoing.len();
        let assigned = (|| -> Result<()> {
            if let Some(agent) = assignee {
                self.task_command(Command::AssignTask {
                    task,
                    agent,
                    revision: 0,
                })?;
                if start {
                    let revision = self.snapshot.tasks[&task].revision;
                    self.task_command(Command::StartAssignedTask {
                        task,
                        revision,
                    })?;
                }
            }
            Ok(())
        })();
        self.checkpoints.truncate(checkpoints);
        self.outgoing.truncate(outgoing);
        self.snapshot.sequence = sequence;
        if let Err(error) = assigned {
            self.snapshot.tasks.remove(&task);
            self.snapshot.task_metadata.remove(&task);
            for agent in self.snapshot.agents.values_mut() {
                agent.queue.retain(|queued| *queued != task);
            }
            return Err(error);
        }
        self.snapshot.collaboration.tasks.push(TaskLink {
            reviewer,
            group,
            task,
            source,
            author,
        });
        self.publish(EventKind::Changed);
        Ok(json!({"id": task, "group": group,
            "task": self.snapshot.tasks[&task],
            "metadata": self.snapshot.task_metadata(task)}))
    }

    pub(crate) fn collaboration_control_task(
        &mut self,
        principal: Principal,
        group: Id,
        task: Id,
        revision: u64,
        operation: TaskOperation,
    ) -> Result<Value> {
        self.snapshot
            .collaboration
            .require_manager(group, &principal)?;
        if !self
            .snapshot
            .collaboration
            .tasks
            .iter()
            .any(|link| link.group == group && link.task == task)
        {
            return Err(Error::PermissionDenied("任务未关联当前群".into()));
        }
        if let Principal::Agent { agent, .. } = principal {
            let metadata = self.snapshot.task_metadata(task);
            if metadata.is_some_and(|metadata| metadata.creator != Some(agent))
            {
                return Err(Error::PermissionDenied(
                    "模型仅管理自己创建的群任务".into(),
                ));
            }
        }
        let command = match operation {
            TaskOperation::Assign { agent } => {
                self.collaboration_task_member(group, agent)?;
                if self.snapshot.collaboration.tasks.iter().any(|link| {
                    link.task == task && link.reviewer == Some(agent)
                }) {
                    return Err(Error::InvalidArguments(
                        "群任务执行者和独立审查者须不同".into(),
                    ));
                }
                Command::AssignTask {
                    task,
                    agent,
                    revision,
                }
            }
            TaskOperation::Start => {
                Command::StartAssignedTask { task, revision }
            }
            TaskOperation::Pause => Command::Pause { task, revision },
            TaskOperation::Resume => Command::Resume { task, revision },
            TaskOperation::Cancel => Command::Cancel {
                task,
                revision,
                cascade: true,
            },
            TaskOperation::Accept => {
                if !matches!(principal, Principal::User) {
                    return Err(Error::PermissionDenied(
                        "验收由可信用户完成".into(),
                    ));
                }
                Command::Accept { task, revision }
            }
        };
        self.command_internal(command)?;
        Ok(json!({"id": task, "task": self.snapshot.tasks[&task],
            "metadata": self.snapshot.task_metadata(task)}))
    }

    pub(crate) fn collaboration_task_member(
        &self,
        group: Id,
        agent: Id,
    ) -> Result<()> {
        self.agent_of(agent)?;
        let group = self.snapshot.collaboration.group(group)?;
        if !group
            .members
            .iter()
            .any(|member| member.agent == agent && member.effective())
        {
            return Err(collaboration::Failure::UnknownMember { agent }.into());
        }
        Ok(())
    }
}
