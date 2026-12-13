//! 仅投影权威门控、队列与当前租约；准入细分缺失时明确等待调度。
use magumu_session_api::{
    ExecutionSubject, InteractionKind, RunState, Snapshot, Task, TaskState,
};
use magumu_tasks::TaskSnapshotExt;
use std::collections::BTreeSet;

pub(super) fn project(
    snapshot: &Snapshot,
    task: &Task,
) -> Option<(String, String)> {
    match task.state {
        TaskState::Unassigned => pair("未分配", "等待分配执行者"),
        TaskState::Paused | TaskState::Pausing => {
            pair(super::state(&task.state), "任务暂停门控")
        }
        TaskState::Queued | TaskState::Blocked => queued(snapshot, task),
        TaskState::Running | TaskState::AwaitingInput => active(snapshot, task),
        _ => None,
    }
}

fn pair(state: &str, reason: &str) -> Option<(String, String)> {
    Some((state.into(), reason.into()))
}

fn queued(snapshot: &Snapshot, task: &Task) -> Option<(String, String)> {
    if task.assigned.is_none() {
        return pair("等待执行者", "等待分配执行者");
    }
    if let Some(gate) = gate(snapshot, task) {
        return Some(gate);
    }
    if !snapshot.task_ready(task.id) {
        return pair("等待任务门控", "等待调度器确认任务门控与祖先执行收尾");
    }
    let Some(agent) = task.assigned.and_then(|id| snapshot.agents.get(&id))
    else {
        return pair("等待执行者", "执行者尚未出现在快照中");
    };
    if let Some(issue) = snapshot.workspace_failures.get(&agent.id) {
        return Some(("工作区不可用".into(), issue.to_string()));
    }
    if !agent.enabled {
        return pair("等待执行者", "执行者已停用，等待允许调度");
    }
    let mut reason = "等待调度/执行槽，尚未开始".to_string();
    if let Some(current) = agent.current {
        reason.push_str(&format!("；执行者当前执行 #{current}"));
    }
    let state = if agent.queue.contains(&task.id) {
        "排队待执行"
    } else {
        "等待调度"
    };
    Some((state.into(), reason))
}

/// 与 task_ready 共用其最终裁决；此处只列出可直接观察的阻塞事实。
fn gate(snapshot: &Snapshot, task: &Task) -> Option<(String, String)> {
    let mut next = Some(task.id);
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            break;
        }
        let ancestor = snapshot.tasks.get(&id)?;
        let meta = snapshot.task_metadata.get(&id);
        if meta.is_some_and(|m| m.paused)
            || matches!(ancestor.state, TaskState::Paused | TaskState::Pausing)
        {
            return Some(("等待暂停门控".into(), format!("任务 #{id} 已暂停")));
        }
        if let Some(stop) = meta.and_then(|m| m.stop.as_ref()) {
            return Some((
                "阻塞".into(),
                format!("任务 #{id}：{}", stop.reason),
            ));
        }
        if id == task.id && meta.is_some_and(|m| !m.started) {
            return pair("就绪（待启动）", "等待显式开始任务");
        }
        let pending: Vec<_> = ancestor
            .dependencies
            .iter()
            .filter(|dep| {
                snapshot
                    .tasks
                    .get(*dep)
                    .is_none_or(|t| t.state != TaskState::Completed)
            })
            .map(|dep| format!("#{dep}"))
            .collect();
        if !pending.is_empty() {
            return Some((
                "等待依赖".into(),
                format!("任务 #{id} 等待前置通过审查：{}", pending.join(", ")),
            ));
        }
        let children: Vec<_> = meta
            .into_iter()
            .flat_map(|m| &m.split_children)
            .filter(|child| {
                snapshot
                    .tasks
                    .get(*child)
                    .is_none_or(|t| t.state != TaskState::Completed)
            })
            .map(|child| format!("#{child}"))
            .collect();
        if id == task.id && !children.is_empty() {
            return Some((
                "等待子图".into(),
                format!("等待子任务通过审查：{}", children.join(", ")),
            ));
        }
        next = meta.and_then(|m| {
            m.review_of.as_ref().map(|r| r.task).or(m.split_parent)
        });
    }
    None
}

fn active(snapshot: &Snapshot, task: &Task) -> Option<(String, String)> {
    // 历史资源告警与旧租约交互均不能覆盖当前执行阶段。
    let run = snapshot.runs.get(task.attempts.last()?)?;
    if run.subject != ExecutionSubject::Task(task.id)
        || run.task != task.id
        || run.lease != task.lease
        || Some(run.agent) != task.assigned
    {
        return None;
    }
    match run.state {
        RunState::Queued => {
            Some(("等待资源".into(), format!("Run #{} 等待执行资源", run.id)))
        }
        RunState::AwaitingInput => {
            let reasons: Vec<_> = snapshot
                .interactions
                .values()
                .filter(|i| {
                    i.run == run.id
                        && i.task == task.id
                        && i.agent == run.agent
                        && i.lease == run.lease
                        && !i.expired
                        && i.answer.is_none()
                })
                .map(|i| match &i.kind {
                    InteractionKind::Question { question, .. } => {
                        question.clone()
                    }
                    InteractionKind::Approval { tool, arguments } => {
                        format!("等待批准工具 {tool}：{arguments}")
                    }
                })
                .collect();
            pair(
                "等待输入",
                &if reasons.is_empty() {
                    "等待用户回答或批准".into()
                } else {
                    reasons.join("；")
                },
            )
        }
        RunState::Compressing => pair("运行", "正在压缩上下文"),
        RunState::Generating => pair("运行", "模型正在生成"),
        RunState::ExecutingTools => pair("运行", "正在执行工具"),
        _ => None,
    }
}
