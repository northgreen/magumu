use crate::*;

/// Assignment instructions consumed by the host's queue/lease owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignmentRequest {
    /// Existing task.
    pub task: Id,
    /// Validated execution agent.
    pub agent: Id,
    /// Preserve pause across assignment.
    pub paused: bool,
    /// Explicitly hold until StartAssignedTask.
    pub hold_start: bool,
}

/// Check assignment state after the host's revision and agent checks.
pub fn assign_task(
    snapshot: &Snapshot,
    task: Id,
    agent: Id,
    controlled: bool,
) -> Result<AssignmentRequest> {
    let t = snapshot
        .tasks
        .get(&task)
        .ok_or_else(|| invalid("任务缺失"))?;
    if !matches!(
        t.state,
        TaskState::Unassigned | TaskState::Paused | TaskState::Blocked
    ) || controlled
    {
        return Err(invalid("任务需空闲后分配"));
    }
    Ok(AssignmentRequest {
        task,
        agent,
        paused: t.state == TaskState::Paused
            || snapshot.task_metadata(task).is_some_and(|m| m.paused),
        hold_start: true,
    })
}

/// Check explicit start state before the host assigns a fresh lease.
pub fn start_assigned_task(
    snapshot: &Snapshot,
    task: Id,
    controlled: bool,
) -> Result<AssignmentRequest> {
    let t = snapshot
        .tasks
        .get(&task)
        .ok_or_else(|| invalid("任务缺失"))?;
    if snapshot.task_metadata(task).is_none_or(|m| m.started) {
        return Err(invalid("任务已经开始"));
    }
    if controlled || !matches!(t.state, TaskState::Queued | TaskState::Blocked)
    {
        return Err(invalid("任务当前状态禁止开始"));
    }
    let agent = t.assigned.ok_or_else(|| invalid("任务尚未分配"))?;
    Ok(AssignmentRequest {
        task,
        agent,
        paused: false,
        hold_start: false,
    })
}

/// Build a validated dependency edit with no partial mutation.
pub fn set_task_dependencies(
    snapshot: &Snapshot,
    task: Id,
    dependencies: Vec<Id>,
    controlled: bool,
) -> Result<TaskDecision<Id>> {
    let t = snapshot
        .tasks
        .get(&task)
        .ok_or_else(|| invalid("任务缺失"))?;
    ensure_task_editable(t, controlled)?;
    validate_dependencies(snapshot, task, &dependencies)?;
    let mut candidate = TaskDecision::changed(snapshot, task);
    candidate.guard_graph(snapshot);
    let t = candidate.task_mut(snapshot, task);
    t.dependencies = dependencies;
    t.revision += 1;
    Ok(candidate)
}

/// Link an independently allocated review task after host role/model checks.
pub fn bind_review(
    snapshot: &Snapshot,
    target: Id,
    review: Id,
    reviewer: Id,
) -> Result<TaskDecision<()>> {
    let task = snapshot.tasks.get(&target).ok_or(Failure::Cancelled)?;
    let executor = task.assigned.ok_or(Failure::Cancelled)?;
    if reviewer == executor {
        return Err(Failure::InvalidArguments("执行者无法审查自己".into()));
    }
    let completion = task
        .completion
        .as_ref()
        .ok_or_else(|| invalid("缺少受管完成事实"))?;
    if target == review || !snapshot.tasks.contains_key(&review) {
        return Err(invalid("审查任务身份无效"));
    }
    let mut candidate = TaskDecision::changed(snapshot, ());
    let m = candidate.metadata_mut(snapshot, review);
    m.review_of = Some(ReviewBinding {
        task: target,
        artifact: completion.lease,
        executor,
    });
    m.started = true;
    candidate.metadata_mut(snapshot, target).review_task = Some(review);
    Ok(candidate)
}
