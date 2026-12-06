//! 独立受管审查；结构化结论持久确认后等待真实 Run 排空。
use crate::coordinator::Engine;
use crate::dispatch::TaskDraft;
use crate::*;

impl Engine {
    /// 人工裁决失效已有自动审查，保留其真实执行与副作用记录。
    pub(crate) fn invalidate_task_review(&mut self, task: Id) {
        let review = self
            .snapshot
            .task_metadata
            .entry(task)
            .or_default()
            .review_task
            .take();
        if let Some(run) = review
            .and_then(|id| self.snapshot.tasks.get(&id))
            .and_then(|task| task.attempts.last())
            && let Some(control) = self.controls.get_mut(run)
        {
            control.cancel.cancel();
        }
    }

    pub(crate) fn record_manual_review(
        &mut self,
        task: Id,
        accepted: bool,
        reason: String,
    ) {
        let artifact = self.snapshot.tasks[&task].lease;
        self.snapshot
            .task_metadata
            .entry(task)
            .or_default()
            .reviews
            .push(TaskReview {
                automatic: false,
                reviewer: None,
                run: None,
                artifact,
                verdict: ReviewVerdict { accepted, reason },
            });
    }

    pub(crate) fn schedule_task_reviews(&mut self) {
        let candidates: Vec<_> = self
            .snapshot
            .tasks
            .values()
            .filter(|task| {
                task.state == TaskState::AwaitingReview
                    && (task.assigned.is_some_and(|agent| {
                        self.snapshot.approval.yolo(agent)
                    }) || self.snapshot.collaboration.tasks.iter().any(
                        |link| link.task == task.id && link.reviewer.is_some(),
                    ))
                    && self.snapshot.task_metadata(task.id).is_none_or(|m| {
                        m.review_of.is_none()
                            && m.review_task.is_none()
                            && m.review_blocked.is_none()
                    })
            })
            .map(|task| task.id)
            .collect();
        for task in candidates {
            if let Err(error) = self.start_task_review(task) {
                self.snapshot
                    .task_metadata
                    .entry(task)
                    .or_default()
                    .review_blocked =
                    Some(format!("审查受阻：{}", error.kind()));
                self.publish(EventKind::Changed);
            }
        }
    }

    fn start_task_review(&mut self, task: Id) -> Result<()> {
        let target = self.snapshot.tasks[&task].clone();
        let executor = target.assigned.ok_or(Error::Cancelled)?;
        let owner = self
            .snapshot
            .agents
            .get(&executor)
            .ok_or(Error::Cancelled)?
            .clone();
        let completion = target.completion.as_ref().ok_or_else(|| {
            Error::InvalidTransition("缺少受管完成事实".into())
        })?;
        let group_link = self
            .snapshot
            .collaboration
            .tasks
            .iter()
            .find(|link| link.task == task)
            .cloned();
        let reviewer = if let Some(reviewer) =
            group_link.as_ref().and_then(|link| link.reviewer)
        {
            self.collaboration_task_member(
                group_link.as_ref().unwrap().group,
                reviewer,
            )?;
            if reviewer == executor {
                return Err(Error::InvalidArguments(
                    "执行者无法审查自己".into(),
                ));
            }
            self.task_model_ready(reviewer, None)?;
            reviewer
        } else {
            if group_link.is_some() {
                return Err(Error::InvalidTransition(
                    "群Task自动审查需要明确的独立审查成员".into(),
                ));
            }
            if !self.snapshot.roles.contains_key("reviewer") {
                return Err(Error::Unknown("reviewer role".into()));
            }
            self.task_model_ready(executor, None)?;
            self.command_internal(Command::CreateAgent {
                name: format!("Task {task} reviewer"),
                role: "reviewer".into(),
                model: owner.model,
                workspace: owner.workspace,
            })?
        };
        let shadow = self
            .snapshot
            .task_metadata(task)
            .and_then(|m| m.shadow.as_ref());
        let prompt = format!(
            "独立审查 Task {task}，成果 lease {}。\n目标：{}\n验收：{}\n\
             完成摘要：{}\n原始整体义务：{shadow:?}\n\
             请检查真实成果及全部覆盖关系，单独调用 task_review 提交\
             accepted 与 reason。身份由宿主绑定。",
            completion.lease,
            target.title,
            target.acceptance,
            completion.summary,
        );
        let evidence = self.snapshot.task_split_evidence(task);
        let review = self.insert_task(TaskDraft {
            title: format!("{prompt}\n子图证据：{evidence}"),
            acceptance: "结构化审查原任务整体成果".into(),
            parent: Some(task),
            dependencies: vec![],
            budget: Some(TaskBudget::default()),
            blocks: vec![],
        })?;
        self.snapshot
            .task_metadata
            .get_mut(&review)
            .unwrap()
            .review_of = Some(ReviewBinding {
            task,
            artifact: completion.lease,
            executor,
        });
        self.snapshot
            .task_metadata
            .get_mut(&review)
            .unwrap()
            .started = true;
        self.snapshot
            .task_metadata
            .entry(task)
            .or_default()
            .review_task = Some(review);
        self.assign(review, reviewer);
        if let Some(link) = group_link {
            self.snapshot.collaboration.tasks.push(
                crate::collaboration::TaskLink {
                    group: link.group,
                    task: review,
                    source: link.source,
                    author: crate::collaboration::Principal::User,
                    reviewer: None,
                },
            );
        }
        self.publish(EventKind::Changed);
        Ok(())
    }

    pub(crate) fn task_exit(
        &mut self,
        agent: Id,
        task: Id,
        run: Id,
        lease: u64,
        action: TaskExit,
    ) -> Result<TaskCompletion> {
        self.check_task_completion(run)?;
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        if execution.agent != agent
            || execution.task != task
            || execution.lease != lease
        {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::Stale,
            ));
        }
        let binding = self
            .snapshot
            .task_metadata(task)
            .and_then(|m| m.review_of.clone());
        let summary = match action {
            TaskExit::Complete(summary) => {
                if binding.is_some() {
                    return Err(Error::InvalidTransition(
                        "审查任务必须调用 task_review".into(),
                    ));
                }
                return self.complete_task(agent, task, run, lease, summary);
            }
            TaskExit::Stop {
                blocked,
                reason,
                evidence,
            } => {
                self.stop_task(
                    task,
                    blocked,
                    reason.clone(),
                    evidence,
                    Some(run),
                )?;
                reason
            }
            TaskExit::Review(verdict) => {
                let binding = binding.ok_or_else(|| {
                    Error::InvalidTransition("当前任务缺少审查绑定".into())
                })?;
                let target = self
                    .snapshot
                    .tasks
                    .get(&binding.task)
                    .ok_or(Error::Cancelled)?;
                if agent == binding.executor
                    || target.state != TaskState::AwaitingReview
                    || target.lease != binding.artifact
                    || self
                        .snapshot
                        .task_metadata(binding.task)
                        .is_none_or(|m| m.review_task != Some(task))
                    || verdict.reason.trim().is_empty()
                {
                    return Err(Error::InvalidTransition(
                        "审查身份或成果版本已失效".into(),
                    ));
                }
                let summary = verdict.reason.clone();
                self.snapshot.task_metadata.get_mut(&task).unwrap().verdict =
                    Some(verdict);
                // 审查任务完成自身 Run；其结论只在排空后应用。
                self.complete_task(agent, task, run, lease, summary.clone())?;
                summary
            }
        };
        self.publish(EventKind::Changed);
        Ok(TaskCompletion {
            agent,
            run,
            lease,
            summary,
        })
    }

    pub(crate) fn finish_task_review(&mut self, task: Id, run: Id) {
        let Some(metadata) = self.snapshot.task_metadata(task).cloned() else {
            return;
        };
        let Some(binding) = metadata.review_of else {
            return;
        };
        let reviewer = self.snapshot.runs[&run].agent;
        let valid = self.snapshot.tasks.get(&binding.task).is_some_and(|t| {
            t.state == TaskState::AwaitingReview
                && t.lease == binding.artifact
                && reviewer != binding.executor
        }) && self
            .snapshot
            .task_metadata(binding.task)
            .is_some_and(|m| m.review_task == Some(task));
        if !valid {
            return;
        }
        let success = self.snapshot.runs[&run].state == RunState::Completed;
        let Some(verdict) = metadata.verdict.filter(|_| success) else {
            self.snapshot
                .task_metadata
                .entry(binding.task)
                .or_default()
                .review_blocked = Some("审查执行失败或缺少结构化结论".into());
            return;
        };
        let target_metadata =
            self.snapshot.task_metadata.entry(binding.task).or_default();
        target_metadata.reviews.push(TaskReview {
            automatic: true,
            reviewer: Some(reviewer),
            run: Some(run),
            artifact: binding.artifact,
            verdict: verdict.clone(),
        });
        target_metadata.review_task = None;
        self.snapshot.tasks.get_mut(&task).unwrap().state =
            TaskState::Completed;
        if verdict.accepted {
            let target = self.snapshot.tasks.get_mut(&binding.task).unwrap();
            target.state = TaskState::Completed;
            target.revision += 1;
        } else {
            let target = self.snapshot.tasks.get_mut(&binding.task).unwrap();
            target
                .title
                .push_str(&format!("\n审查返工：{}", verdict.reason));
            self.assign(binding.task, binding.executor);
        }
    }
}
