use crate::*;

/// Freeze a split after the host allocates and validates child identities.
/// Children must already be inserted in a private candidate snapshot.
pub fn bind_split(
    snapshot: &Snapshot,
    task: Id,
    nodes: &[TaskSplitNode],
    ids: &[Id],
) -> Result<TaskDecision<()>> {
    ensure_task_splittable(snapshot, task)?;
    validate_split(nodes)?;
    if ids.len() != nodes.len()
        || ids.iter().collect::<std::collections::BTreeSet<_>>().len()
            != ids.len()
        || ids
            .iter()
            .any(|id| *id == task || !snapshot.tasks.contains_key(id))
    {
        return Err(invalid("拆分子任务身份无效"));
    }
    let parent = &snapshot.tasks[&task];
    let mut decision = TaskDecision::changed(snapshot, ());
    for (index, node) in nodes.iter().enumerate() {
        let id = ids[index];
        decision.task_mut(snapshot, id).dependencies =
            node.dependencies.iter().map(|index| ids[*index]).collect();
        let metadata = decision.metadata_mut(snapshot, id);
        metadata.split_parent = Some(task);
        metadata.coverage = node.coverage.clone();
    }
    let m = decision.metadata_mut(snapshot, task);
    m.shadow = Some(TaskShadow {
        executor: parent.assigned,
        authority: parent.authority.clone(),
        ceiling: parent.ceiling.clone(),
        handoff_ceilings: parent
            .handoff_ceilings
            .iter()
            .map(|(source, role)| TaskCeiling {
                source: *source,
                role: role.clone(),
            })
            .collect(),
        title: parent.title.clone(),
        acceptance: parent.acceptance.clone(),
        budget: parent.budget.clone(),
        usage: parent.usage.clone(),
        dependencies: parent.dependencies.clone(),
    });
    m.split_children = ids.to_vec();
    decision.remove_from_queues(snapshot, task);
    let t = decision.task_mut(snapshot, task);
    t.state = TaskState::Blocked;
    t.revision += 1;
    decision.cancel.extend(
        parent
            .attempts
            .last()
            .map(|run| CancelRequest { run: *run }),
    );
    Ok(decision)
}

/// Original whole-task obligations included in independent review prompts.
pub fn review_prompt(snapshot: &Snapshot, task: Id) -> Result<String> {
    let target = snapshot.tasks.get(&task).ok_or(Failure::Cancelled)?;
    let completion = target
        .completion
        .as_ref()
        .ok_or_else(|| invalid("缺少受管完成事实"))?;
    let shadow = snapshot.task_metadata(task).and_then(|m| m.shadow.as_ref());
    let prompt = format!(
        "独立审查 Task {task}，成果 lease {}。\n目标：{}\n验收：{}\n\
         完成摘要：{}\n原始整体义务：{shadow:?}\n\
         请检查真实成果及全部覆盖关系，单独调用 task_review 提交\
         accepted 与 reason。身份由宿主绑定。",
        completion.lease, target.title, target.acceptance, completion.summary,
    );
    Ok(format!(
        "{prompt}\n子图证据：{}",
        snapshot.task_split_evidence(task)
    ))
}
