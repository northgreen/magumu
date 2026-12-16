//! 独立受管审查；结构化结论持久确认后等待真实 Run 排空。
use crate::coordinator::Engine;
use crate::dispatch::TaskDraft;
use crate::*;

#[path = "components/task_review_candidates.rs"]
pub(crate) mod candidates;

impl Engine {
    /// 人工裁决失效已有自动审查，保留其真实执行与副作用记录。
    pub(crate) fn invalidate_task_review(&mut self, task: Id) {
        let mut decision =
            magumu_tasks::invalidate_task_review(&self.snapshot, task);
        let cancellations = std::mem::take(&mut decision.cancel);
        decision
            .apply_to(&mut self.snapshot)
            .expect("同步 Actor 候选的修订与租约保持一致");
        for cancel in cancellations {
            if let Some(control) = self.controls.get_mut(&cancel.run) {
                control.cancel.cancel();
            }
        }
    }

    pub(crate) fn record_manual_review(
        &mut self,
        task: Id,
        accepted: bool,
        reason: String,
    ) {
        let decision = magumu_tasks::record_manual_review(
            &self.snapshot,
            task,
            accepted,
            reason,
        )
        .expect("人工裁决已完成任务身份检查");
        decision
            .apply_to(&mut self.snapshot)
            .expect("同步 Actor 候选的修订与租约保持一致");
    }

    pub(crate) async fn schedule_task_reviews(&mut self) {
        let application = self.client.application();
        let candidates = match candidates::select(
            &application,
            magumu_tasks::review_inputs(&self.snapshot).collect(),
        )
        .await
        {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(%error, "无法计算任务审查候选");
                return;
            }
        };
        for task in candidates {
            if let Err(error) = self.start_task_review(task).await {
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

    async fn start_task_review(&mut self, task: Id) -> Result<()> {
        let capabilities: magumu_tasks::ReviewCapabilities = self
            .snapshot
            .agents
            .iter()
            .map(|(id, owner)| {
                (*id, self.task_model_capability(owner, &owner.model))
            })
            .collect();
        let plan =
            magumu_tasks::plan_review(&self.snapshot, task, &capabilities)?;
        plan.check_source(&self.snapshot, &capabilities)?;
        let reviewer = match &plan.reviewer {
            magumu_tasks::ReviewerSelection::Existing(id) => *id,
            magumu_tasks::ReviewerSelection::Create {
                name,
                role,
                model,
                workspace,
            } => {
                self.prepared_command(Command::CreateAgent {
                    name: name.clone(),
                    role: role.clone(),
                    model: model.clone(),
                    workspace: workspace.clone(),
                })
                .await?
            }
        };
        let review = self.insert_task(TaskDraft {
            title: plan.draft.title.clone(),
            acceptance: plan.draft.acceptance.clone(),
            parent: Some(plan.draft.parent),
            dependencies: vec![],
            budget: Some(plan.draft.budget.clone()),
            blocks: vec![],
        })?;
        let publication = plan
            .bind(&self.snapshot, review, reviewer, &capabilities)?
            .apply_to(&mut self.snapshot)?;
        self.assign(review, publication.reviewer);
        if let Some(link) = publication.link {
            self.snapshot.collaboration.tasks.push(link);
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
        let mut decision = magumu_tasks::task_exit(
            &self.snapshot,
            self.completion_control(run),
            task,
            TaskCompletion {
                agent,
                run,
                lease,
                summary: String::new(),
            },
            action,
        )?;
        let cancellations = std::mem::take(&mut decision.cancel);
        let result = decision.apply_to(&mut self.snapshot)?;
        for cancel in cancellations {
            if let Some(control) = self.controls.get_mut(&cancel.run) {
                control.cancel.cancel();
            }
        }
        self.publish(EventKind::Changed);
        Ok(result)
    }

    pub(crate) fn finish_task_review(&mut self, task: Id, run: Id) {
        let decision =
            magumu_tasks::finish_task_review(&self.snapshot, task, run);
        let outcome = decision
            .apply_to(&mut self.snapshot)
            .expect("同步 Actor 候选的修订与租约保持一致");
        if let magumu_tasks::ReviewOutcome::Reassign { task, agent } = outcome {
            self.assign(task, agent);
        }
    }
}
