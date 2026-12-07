use crate::*;

/// Remove an obsolete review binding and request host cancellation.
pub fn invalidate_task_review(
    snapshot: &Snapshot,
    task: Id,
) -> TaskDecision<()> {
    let mut decision = TaskDecision::changed(snapshot, ());
    if !snapshot.tasks.contains_key(&task) {
        decision.publish.clear();
        return decision;
    }
    let review = decision.metadata_mut(snapshot, task).review_task.take();
    if let Some(id) = review.filter(|id| snapshot.tasks.contains_key(id)) {
        decision.guard(snapshot, id);
    }
    let cancel = review
        .and_then(|id| snapshot.tasks.get(&id))
        .and_then(|task| task.attempts.last())
        .map(|run| CancelRequest { run: *run });
    decision.cancel.extend(cancel);
    decision
}

/// Record a trusted user's verdict for the current artifact.
pub fn record_manual_review(
    snapshot: &Snapshot,
    task: Id,
    accepted: bool,
    reason: String,
) -> Result<TaskDecision<()>> {
    let target = snapshot
        .tasks
        .get(&task)
        .ok_or_else(|| invalid("任务缺失"))?;
    let mut decision = TaskDecision::changed(snapshot, ());
    decision
        .metadata_mut(snapshot, task)
        .reviews
        .push(TaskReview {
            automatic: false,
            reviewer: None,
            run: None,
            artifact: target.lease,
            verdict: ReviewVerdict { accepted, reason },
        });
    Ok(decision)
}

/// Eligible independent reviews; host creates reviewers and actual tasks.
pub fn review_candidates(snapshot: &Snapshot) -> Vec<Id> {
    snapshot
        .tasks
        .values()
        .filter(|task| {
            task.state == TaskState::AwaitingReview
                && (task.assigned.is_some_and(|a| snapshot.approval.yolo(a))
                    || snapshot.collaboration.tasks.iter().any(|link| {
                        link.task == task.id && link.reviewer.is_some()
                    }))
                && snapshot.task_metadata(task.id).is_none_or(|m| {
                    m.review_of.is_none()
                        && m.review_task.is_none()
                        && m.review_blocked.is_none()
                })
        })
        .map(|task| task.id)
        .collect()
}

/// Validate a structured review against the exact original artifact.
pub fn validate_review(
    snapshot: &Snapshot,
    task: Id,
    agent: Id,
    verdict: &ReviewVerdict,
) -> Result<ReviewBinding> {
    let binding = snapshot
        .task_metadata(task)
        .and_then(|m| m.review_of.clone())
        .ok_or_else(|| invalid("当前任务缺少审查绑定"))?;
    let target = snapshot
        .tasks
        .get(&binding.task)
        .ok_or(Failure::Cancelled)?;
    if agent == binding.executor
        || target.state != TaskState::AwaitingReview
        || target.lease != binding.artifact
        || snapshot
            .task_metadata(binding.task)
            .is_none_or(|m| m.review_task != Some(task))
        || verdict.reason.trim().is_empty()
    {
        return Err(invalid("审查身份或成果版本已失效"));
    }
    Ok(binding)
}

/// Host action following a fully drained review execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewOutcome {
    /// Stale or unrelated review, no state changes.
    Ignored,
    /// Review failed or omitted its structured verdict.
    Blocked,
    /// Original task accepted.
    Accepted,
    /// Host must reassign the original task to its executor.
    Reassign { task: Id, agent: Id },
}

/// Apply a review only after the host has drained the real Run.
pub fn finish_task_review(
    snapshot: &Snapshot,
    task: Id,
    run: Id,
) -> TaskDecision<ReviewOutcome> {
    let mut candidate = TaskDecision::changed(snapshot, ReviewOutcome::Ignored);
    let Some(metadata) = snapshot.task_metadata(task).cloned() else {
        return unchanged(candidate);
    };
    let Some(binding) = metadata.review_of else {
        return unchanged(candidate);
    };
    let Some(execution) = snapshot.runs.get(&run) else {
        return unchanged(candidate);
    };
    let reviewer = execution.agent;
    let valid = snapshot.tasks.get(&binding.task).is_some_and(|t| {
        t.state == TaskState::AwaitingReview
            && t.lease == binding.artifact
            && reviewer != binding.executor
    }) && snapshot
        .task_metadata(binding.task)
        .is_some_and(|m| m.review_task == Some(task));
    if !valid {
        return unchanged(candidate);
    }
    if !snapshot.tasks.contains_key(&task) {
        return unchanged(candidate);
    }
    candidate.guard(snapshot, task);
    candidate.guard_run(snapshot, run);
    let Some(verdict) = metadata
        .verdict
        .filter(|_| execution.state == RunState::Completed)
    else {
        candidate
            .metadata_mut(snapshot, binding.task)
            .review_blocked = Some("审查执行失败或缺少结构化结论".into());
        return candidate.map(ReviewOutcome::Blocked);
    };
    let target = candidate.metadata_mut(snapshot, binding.task);
    target.reviews.push(TaskReview {
        automatic: true,
        reviewer: Some(reviewer),
        run: Some(run),
        artifact: binding.artifact,
        verdict: verdict.clone(),
    });
    target.review_task = None;
    candidate.task_mut(snapshot, task).state = TaskState::Completed;
    let target = candidate.task_mut(snapshot, binding.task);
    let outcome = if verdict.accepted {
        target.state = TaskState::Completed;
        target.revision += 1;
        ReviewOutcome::Accepted
    } else {
        target
            .title
            .push_str(&format!("\n审查返工：{}", verdict.reason));
        ReviewOutcome::Reassign {
            task: binding.task,
            agent: binding.executor,
        }
    };
    candidate.map(outcome)
}

fn unchanged(
    mut decision: TaskDecision<ReviewOutcome>,
) -> TaskDecision<ReviewOutcome> {
    decision.publish.clear();
    decision
}
