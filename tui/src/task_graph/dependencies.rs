//! 将直接依赖、执行祖先门控及子图汇合投影为同一组实际前置边。
use magumu_session_api::{Id, Snapshot, Task};
use std::collections::BTreeSet;

pub(super) struct Dependencies {
    pub incoming: Vec<Id>,
    pub description: String,
}

pub(super) fn project(snapshot: &Snapshot, task: &Task) -> Dependencies {
    let direct: BTreeSet<_> = task.dependencies.iter().copied().collect();
    let inherited = inherited(snapshot, task.id);
    let joined: BTreeSet<_> = snapshot
        .task_metadata
        .get(&task.id)
        .map(|meta| meta.split_children.iter().copied().collect())
        .unwrap_or_default();
    let incoming = direct
        .iter()
        .chain(&inherited)
        .chain(&joined)
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut description = format!("前置 [{}]", labels(&direct));
    if !inherited.is_empty() {
        description.push_str(&format!(" · 继承 [{}]", labels(&inherited)));
    }
    if !joined.is_empty() {
        description.push_str(&format!(" · 拆分汇合 [{}]", labels(&joined)));
    }
    Dependencies {
        incoming,
        description,
    }
}

fn inherited(snapshot: &Snapshot, id: Id) -> BTreeSet<Id> {
    let mut dependencies = BTreeSet::new();
    let mut seen = BTreeSet::from([id]);
    let mut next = ancestor(snapshot, id);
    while let Some(parent) = next {
        if !seen.insert(parent) {
            break;
        }
        if let Some(task) = snapshot.tasks.get(&parent) {
            dependencies.extend(
                task.dependencies
                    .iter()
                    .copied()
                    .filter(|dependency| *dependency != id),
            );
        }
        next = ancestor(snapshot, parent);
    }
    dependencies
}

fn ancestor(snapshot: &Snapshot, id: Id) -> Option<Id> {
    let metadata = snapshot.task_metadata.get(&id)?;
    metadata
        .review_of
        .as_ref()
        .map(|binding| binding.task)
        .or(metadata.split_parent)
}

fn labels(ids: &BTreeSet<Id>) -> String {
    ids.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
}
