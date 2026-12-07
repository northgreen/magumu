use crate::*;
use std::collections::BTreeSet;

/// Task projections over the shared session snapshot.
pub trait TaskSnapshotExt {
    /// Lifecycle metadata, absent for legacy tasks.
    fn task_metadata(&self, id: Id) -> Option<&TaskMetadata>;
    /// Budget ancestors, including delegation, nearest first.
    fn task_budget_chain(&self, id: Id) -> Result<Vec<Id>>;
    /// Scheduling ancestors, including split and review relations.
    fn task_scope_chain(&self, id: Id) -> Result<Vec<Id>>;
    /// Whether dependencies and inherited scheduling gates are ready.
    fn task_ready(&self, id: Id) -> bool;
    /// Actual split artifacts, coverage and review evidence.
    fn task_split_evidence(&self, id: Id) -> String;
}

fn ancestry(s: &Snapshot, id: Id, delegation: bool) -> Result<Vec<Id>> {
    let mut chain = Vec::new();
    let mut next = Some(id);
    while let Some(id) = next {
        if chain.contains(&id) || !s.tasks.contains_key(&id) {
            return Err(invalid("任务预算关系损坏"));
        }
        chain.push(id);
        next = s
            .task_metadata(id)
            .and_then(|m| {
                m.review_of.as_ref().map(|r| r.task).or(m.split_parent)
            })
            .or_else(|| delegation.then_some(s.tasks[&id].parent).flatten());
    }
    Ok(chain)
}

impl TaskSnapshotExt for Snapshot {
    fn task_metadata(&self, id: Id) -> Option<&TaskMetadata> {
        self.task_metadata.get(&id)
    }

    fn task_budget_chain(&self, id: Id) -> Result<Vec<Id>> {
        ancestry(self, id, true)
    }

    fn task_scope_chain(&self, id: Id) -> Result<Vec<Id>> {
        ancestry(self, id, false)
    }

    fn task_ready(&self, id: Id) -> bool {
        let Ok(chain) = self.task_scope_chain(id) else {
            return false;
        };
        chain
            .iter()
            .all(|ancestor| scope_ready(self, id, *ancestor))
    }

    fn task_split_evidence(&self, id: Id) -> String {
        let mut evidence = String::new();
        let mut pending = self
            .task_metadata(id)
            .map(|m| m.split_children.clone())
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        while let Some(child) = pending.pop() {
            if !seen.insert(child) {
                continue;
            }
            let Some(task) = self.tasks.get(&child) else {
                continue;
            };
            let metadata = self.task_metadata(child);
            evidence.push_str(&format!(
                "\n子任务 {child}：{}\n验收：{}\n覆盖：{}\n\
                 成果：{:?}\n执行结果：{:?}\n审查证据：{:?}\n",
                task.title,
                task.acceptance,
                metadata.map(|m| m.coverage.as_str()).unwrap_or_default(),
                task.completion,
                task.result,
                metadata.map(|m| &m.reviews),
            ));
            if let Some(metadata) = metadata {
                pending.extend(&metadata.split_children);
            }
        }
        evidence
    }
}

fn review_enabled(s: &Snapshot, task: &Task) -> bool {
    s.task_metadata(task.id).is_none_or(|m| {
        m.review_of.as_ref().is_none_or(|binding| {
            s.tasks.get(&binding.task).is_some_and(|target| {
                target.state == TaskState::AwaitingReview
                    && target.lease == binding.artifact
                    && (target.assigned.is_some_and(|a| s.approval.yolo(a))
                        || s.collaboration.tasks.iter().any(|link| {
                            link.task == binding.task
                                && link.reviewer.is_some()
                                && link.reviewer == task.assigned
                                && s.collaboration
                                    .groups
                                    .iter()
                                    .find(|group| group.id == link.group)
                                    .is_some_and(|group| {
                                        group.members.iter().any(|member| {
                                            Some(member.agent) == link.reviewer
                                                && member.effective()
                                        })
                                    })
                        }))
            })
        })
    })
}

fn scope_ready(s: &Snapshot, id: Id, ancestor: Id) -> bool {
    let task = &s.tasks[&ancestor];
    let metadata = s.task_metadata(ancestor);
    let own = ancestor == id;
    let gate = metadata.is_none_or(|m| !m.paused && m.stop.is_none())
        && !matches!(task.state, TaskState::Paused | TaskState::Pausing);
    let alive = own
        || !matches!(
            task.state,
            TaskState::Cancelled | TaskState::Failed | TaskState::Interrupted
        );
    let drained = own
        || task.attempts.iter().all(|run| {
            s.runs.get(run).is_some_and(|run| {
                matches!(
                    run.state,
                    RunState::Completed
                        | RunState::Failed
                        | RunState::Cancelled
                        | RunState::Interrupted
                )
            })
        });
    let started = !own || metadata.is_none_or(|m| m.started);
    let children = !own
        || metadata.is_none_or(|m| {
            m.split_children.iter().all(|child| {
                s.tasks
                    .get(child)
                    .is_some_and(|t| t.state == TaskState::Completed)
            })
        });
    gate && alive
        && drained
        && started
        && children
        && (!own || review_enabled(s, task))
        && task.dependencies.iter().all(|dep| {
            s.tasks
                .get(dep)
                .is_some_and(|t| t.state == TaskState::Completed)
        })
}

/// Validate dependency edits against split and review ancestry.
pub fn validate_dependencies(
    s: &Snapshot,
    task: Id,
    deps: &[Id],
) -> Result<()> {
    if deps.iter().collect::<BTreeSet<_>>().len() != deps.len() {
        return Err(invalid("前置依赖重复"));
    }
    let mut pending = deps.to_vec();
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if s.task_scope_chain(id)?.contains(&task) {
            return Err(invalid("前置依赖形成环"));
        }
        if !seen.insert(id) {
            continue;
        }
        let t = s.tasks.get(&id).ok_or_else(|| invalid("前置任务缺失"))?;
        pending.extend(&t.dependencies);
        if let Some(m) = s.task_metadata(id) {
            pending.extend(&m.split_children);
        }
    }
    Ok(())
}

/// Validate a complete split graph before any task insertion.
pub fn validate_split(nodes: &[TaskSplitNode]) -> Result<()> {
    if nodes.is_empty() {
        return Err(invalid("拆分图为空"));
    }
    for (index, node) in nodes.iter().enumerate() {
        if node.title.trim().is_empty()
            || node.acceptance.trim().is_empty()
            || node.coverage.trim().is_empty()
            || node.dependencies.contains(&index)
            || node.dependencies.iter().any(|id| *id >= nodes.len())
            || node.dependencies.iter().collect::<BTreeSet<_>>().len()
                != node.dependencies.len()
        {
            return Err(invalid("子图目标、覆盖或依赖无效"));
        }
    }
    let mut done = BTreeSet::new();
    loop {
        let previous = done.len();
        for (index, node) in nodes.iter().enumerate() {
            if node.dependencies.iter().all(|dep| done.contains(dep)) {
                done.insert(index);
            }
        }
        if done.len() == nodes.len() {
            return Ok(());
        }
        if done.len() == previous {
            return Err(invalid("拆分图存在环"));
        }
    }
}
