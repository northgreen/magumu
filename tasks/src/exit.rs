use crate::*;

/// Decide a worker's explicit exit after synchronous host admission.
pub fn task_exit(
    snapshot: &Snapshot,
    control: CompletionControl,
    task: Id,
    completion: TaskCompletion,
    action: TaskExit,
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
    match action {
        TaskExit::Complete(summary) => {
            if snapshot
                .task_metadata(task)
                .is_some_and(|m| m.review_of.is_some())
            {
                return Err(invalid("审查任务必须调用 task_review"));
            }
            complete_task(
                snapshot,
                control,
                TaskCompletion {
                    summary,
                    ..completion
                },
                task,
            )
        }
        TaskExit::Stop {
            blocked,
            reason,
            evidence,
        } => {
            let mut decision = stop_task(
                snapshot,
                task,
                blocked,
                reason.clone(),
                evidence,
                Some(completion.run),
                true,
            )?;
            decision.guard_run(snapshot, completion.run);
            Ok(decision.map(TaskCompletion {
                summary: reason,
                ..completion
            }))
        }
        TaskExit::Review(verdict) => {
            let binding =
                validate_review(snapshot, task, completion.agent, &verdict)?;
            let mut candidate = complete_task(
                snapshot,
                control,
                TaskCompletion {
                    summary: verdict.reason.clone(),
                    ..completion
                },
                task,
            )?;
            candidate.metadata_mut(snapshot, task).verdict = Some(verdict);
            candidate.guard(snapshot, binding.task);
            Ok(candidate)
        }
    }
}
