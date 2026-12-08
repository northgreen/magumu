use crate::*;

/// Record an explicit stop; host reports whether the attempt still controls
/// a live execution and performs cancellation after accepting this candidate.
pub fn stop_task(
    snapshot: &Snapshot,
    task: Id,
    blocked: bool,
    reason: String,
    evidence: String,
    run: Option<Id>,
    active: bool,
) -> Result<TaskDecision<()>> {
    if reason.trim().is_empty() {
        return Err(invalid("停止理由必填"));
    }
    let target = snapshot
        .tasks
        .get(&task)
        .ok_or_else(|| invalid("任务缺失"))?;
    if target.state.terminal() || target.completion.is_some() {
        return Err(invalid("任务已有终态或完成事实"));
    }
    let mut decision = TaskDecision::changed(snapshot, ());
    let m = decision.metadata_mut(snapshot, task);
    m.stop = Some(TaskStop {
        blocked,
        reason,
        evidence,
        run,
        lease: target.lease,
    });
    m.started = false;
    let t = decision.task_mut(snapshot, task);
    if !active {
        t.state = if blocked {
            TaskState::Blocked
        } else {
            TaskState::Failed
        };
    }
    t.revision += 1;
    if active && run.is_none() {
        decision.cancel.extend(
            target
                .attempts
                .last()
                .map(|run| CancelRequest { run: *run }),
        );
    }
    Ok(decision)
}

/// Find split parents ready for host-controlled reassignment.
pub fn integration_candidates(
    snapshot: &Snapshot,
    controlled: impl Fn(Id) -> bool,
) -> Vec<(Id, Id)> {
    snapshot
        .task_metadata
        .iter()
        .filter_map(|(id, m)| {
            let task = snapshot.tasks.get(id)?;
            if m.integrating
                || task.state.terminal()
                || m.split_children.is_empty()
                || !snapshot.task_ready(*id)
                || controlled(*id)
            {
                return None;
            }
            task.assigned.map(|agent| (*id, agent))
        })
        .collect()
}

/// Validate whether a task may be edited after the host drains its controls.
pub fn ensure_task_editable(task: &Task, controlled: bool) -> Result<()> {
    if controlled || task.state.terminal() || task.completion.is_some() {
        return Err(invalid("任务需暂停并排空后编辑"));
    }
    Ok(())
}

/// Validate split eligibility before host allocation of child identities.
pub fn ensure_task_splittable(s: &Snapshot, id: Id) -> Result<()> {
    let parent = s.tasks.get(&id).ok_or_else(|| invalid("任务缺失"))?;
    if parent.state.terminal()
        || parent.completion.is_some()
        || s.task_metadata(id).is_some_and(|m| {
            !m.split_children.is_empty() || m.review_of.is_some()
        })
    {
        return Err(invalid("任务当前状态禁止拆分"));
    }
    Ok(())
}
