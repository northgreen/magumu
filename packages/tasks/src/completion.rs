use crate::*;

/// Host-observed execution control state, captured synchronously.
#[derive(Clone, Copy, Debug)]
pub struct CompletionControl {
    /// Whether the real Run still has a live host control.
    pub present: bool,
    /// Host cancellation token state.
    pub cancelled: bool,
    /// Host stop token state.
    pub stopped: bool,
    /// Actual caller's current task, resolved by the host.
    pub current: Option<Id>,
}

/// Check completion identity without touching runtime controls.
pub fn check_task_completion(
    snapshot: &Snapshot,
    run: Id,
    control: CompletionControl,
) -> Result<()> {
    use TaskCompletionRejection as Reason;
    let reject = |reason| Failure::TaskCompletionRejected(reason);
    let execution = snapshot
        .runs
        .get(&run)
        .ok_or_else(|| reject(Reason::Stale))?;
    let ExecutionSubject::Task(id) = execution.subject else {
        return Err(reject(Reason::NotExplicitTask));
    };
    let task = snapshot
        .tasks
        .get(&id)
        .ok_or_else(|| reject(Reason::Stale))?;
    if task.lease != execution.lease || task.assigned != Some(execution.agent) {
        return Err(reject(Reason::Stale));
    }
    if task.completion.is_some() {
        return Err(reject(Reason::AlreadyCompleted));
    }
    if !control.present {
        return Err(reject(Reason::Stale));
    }
    if control.cancelled
        || control.stopped
        || matches!(task.state, TaskState::Cancelling | TaskState::Cancelled)
    {
        return Err(reject(Reason::Cancelled));
    }
    if control.current != Some(task.id)
        || task.attempts.last() != Some(&run)
        || snapshot.subagents.contains_key(&run)
    {
        return Err(reject(Reason::Stale));
    }
    Ok(())
}

/// Validate model completion capability before paid generation.
pub fn task_model_ready(model: &str, unsupported: bool) -> Result<()> {
    if unsupported {
        return Err(Failure::TaskCompletionUnavailable(model.into()));
    }
    Ok(())
}

/// Build a completion candidate; journal confirmation stays with the host.
pub fn complete_task(
    snapshot: &Snapshot,
    control: CompletionControl,
    completion: TaskCompletion,
    task: Id,
) -> Result<TaskDecision<TaskCompletion>> {
    check_task_completion(snapshot, completion.run, control)?;
    let execution = &snapshot.runs[&completion.run];
    if execution.agent != completion.agent
        || execution.task != task
        || execution.lease != completion.lease
    {
        return Err(Failure::TaskCompletionRejected(
            TaskCompletionRejection::Stale,
        ));
    }
    let mut candidate = TaskDecision::changed(snapshot, completion.clone());
    candidate.guard_run(snapshot, completion.run);
    let target = candidate.task_mut(snapshot, task);
    target.completion = Some(completion.clone());
    target.revision += 1;
    candidate.metadata_mut(snapshot, task).artifact = Some(completion.lease);
    Ok(candidate)
}
