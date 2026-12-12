//! 将已提交事实转换为当前进程可调度的恢复状态。
use crate::{RunState, Snapshot, TaskState};

pub(super) fn recover(snapshot: &mut Snapshot) {
    crate::btw_persistence::remove(snapshot, None);
    crate::mailbox::recover_mail(snapshot);
    recover_executions(snapshot);
    recover_reviews(snapshot);
    recover_resources(snapshot);
    recover_agents(snapshot);
    recover_interactions(snapshot);
    tracing::info!(
        event = "journal_recovered",
        sequence = snapshot.sequence,
        agents = snapshot.agents.len(),
        tasks = snapshot.tasks.len(),
        runs = snapshot.runs.len(),
        "业务历史恢复完成"
    );
}

fn recover_executions(snapshot: &mut Snapshot) {
    for task in snapshot.tasks.values_mut() {
        if matches!(task.state, TaskState::Queued | TaskState::Blocked) {
            task.state = TaskState::Paused;
            task.revision += 1;
        }
        if matches!(
            task.state,
            TaskState::Running
                | TaskState::AwaitingInput
                | TaskState::Pausing
                | TaskState::Cancelling
        ) {
            task.state = TaskState::Interrupted;
            task.revision += 1;
        }
    }
    for turn in snapshot.turns.values_mut() {
        if !turn.execution.state.terminal() {
            turn.execution.state = TaskState::Paused;
            turn.execution.revision += 1;
        }
    }
    for execution in snapshot.internal_executions.values_mut() {
        if !execution.state.terminal() {
            execution.state = TaskState::Interrupted;
            execution.revision += 1;
        }
    }
    for run in snapshot.runs.values_mut() {
        if !matches!(
            run.state,
            RunState::Completed
                | RunState::Cancelled
                | RunState::Failed
                | RunState::Interrupted
        ) {
            run.state = RunState::Interrupted;
        }
    }
}

fn recover_reviews(snapshot: &mut Snapshot) {
    let interrupted = snapshot
        .task_metadata
        .iter()
        .filter_map(|(id, metadata)| {
            let binding = metadata.review_of.as_ref()?;
            let task = snapshot.tasks.get(id)?;
            (task.state == TaskState::Interrupted).then_some(binding.task)
        })
        .collect::<Vec<_>>();
    for task in interrupted {
        snapshot
            .task_metadata
            .entry(task)
            .or_default()
            .review_blocked = Some("审查执行在恢复前中断，等待可信干预".into());
    }
}

fn recover_resources(snapshot: &mut Snapshot) {
    for status in snapshot.resources.values_mut() {
        if !status.released {
            status.reserved_disk_bytes = 0;
            status.global_reserved_disk_bytes = 0;
            status.released = true;
            status.stale = true;
            status.revision = status.revision.saturating_add(1);
        }
    }
}

fn recover_agents(snapshot: &mut Snapshot) {
    for agent in snapshot.agents.values_mut() {
        agent.current = None;
        agent.queue.clear();
    }
    for domain in snapshot.subagents.values_mut() {
        domain.agent.current = None;
        domain.agent.queue.clear();
        domain.drained = true;
    }
    for item in &mut snapshot.interjections {
        if !item.delivered {
            item.run = None;
        }
    }
}

fn recover_interactions(snapshot: &mut Snapshot) {
    for interaction in snapshot.interactions.values_mut() {
        if interaction.answer.is_none() {
            interaction.expired = true;
        }
    }
    for tool in &mut snapshot.tools {
        if matches!(
            tool.state.as_str(),
            "running"
                | "awaiting_approval"
                | "awaiting_resource"
                | "awaiting_batch"
        ) {
            tool.state = "interrupted".into();
            tool.finished_ms.get_or_insert_with(crate::now_ms);
        }
    }
}
