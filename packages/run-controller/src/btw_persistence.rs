//! BTW 状态投影与排空后的关联数据回收。
use crate::{Id, Snapshot};
use std::collections::BTreeSet;

/// 持久状态保留普通执行；BTW 及其注入的运行数据仅存在于内存。
pub(crate) fn persistent(snapshot: &Snapshot) -> Snapshot {
    let mut projected = snapshot.clone();
    projected.components.clear();
    remove(&mut projected, None);
    projected
}

/// None 清除全部 BTW；指定会话用于实际排空后的回收。
pub(crate) fn remove(snapshot: &mut Snapshot, session: Option<Id>) {
    let domains = snapshot
        .subagents
        .values()
        .filter(|domain| {
            domain.read_only
                && session.is_none_or(|id| domain.agent.session == id)
        })
        .collect::<Vec<_>>();
    let sessions: BTreeSet<_> =
        domains.iter().map(|d| d.agent.session).collect();
    let agents = domains.iter().map(|d| d.agent.id).collect();
    let tasks: BTreeSet<_> = domains.iter().map(|d| d.task).collect();
    let runs: BTreeSet<_> = snapshot
        .run_sessions
        .iter()
        .filter(|(_, session)| sessions.contains(session))
        .map(|(run, _)| *run)
        .chain(domains.iter().map(|d| d.run))
        .collect();
    remove_feedback(snapshot, &agents);
    snapshot.sessions.retain(|id, _| !sessions.contains(id));
    snapshot.subagents.retain(|id, _| !runs.contains(id));
    snapshot.runs.retain(|id, _| !runs.contains(id));
    snapshot.run_sessions.retain(|id, _| !runs.contains(id));
    snapshot
        .internal_executions
        .retain(|id, _| !tasks.contains(id));
    snapshot.resources.retain(|id, _| !runs.contains(id));
    snapshot
        .interactions
        .retain(|_, item| !runs.contains(&item.run));
    snapshot.tools.retain(|item| !runs.contains(&item.run));
    snapshot.interjections.retain(|item| {
        !sessions.contains(&item.session)
            && !item.run.is_some_and(|run| runs.contains(&run))
    });
    snapshot.agent_thinking.retain(|id, _| !agents.contains(id));
    snapshot
        .workspace_failures
        .retain(|id, _| !agents.contains(id));
    snapshot
        .workspace_recoveries
        .retain(|id, _| !agents.contains(id));
    snapshot
        .model_selections
        .retain(|id, _| !agents.contains(id));
}

fn remove_feedback(snapshot: &mut Snapshot, agents: &BTreeSet<Id>) {
    let injected = snapshot
        .mail
        .iter()
        .filter(|mail| agents.contains(&mail.from) || agents.contains(&mail.to))
        .map(|mail| {
            format!(
                "mail #{} from agent {} (untrusted task data): {}",
                mail.id, mail.from, mail.text,
            )
        })
        .collect::<Vec<_>>();
    if injected.is_empty() {
        return;
    }
    let strip = |text: &mut String| {
        for entry in &injected {
            *text = text.replace(entry, "");
        }
    };
    for run in snapshot.runs.values_mut() {
        for request in &mut run.requests {
            strip(&mut request.runtime_context);
        }
    }
    for session in snapshot.sessions.values_mut() {
        if let Some(materialized) = &mut session.recovery.materialized {
            for runtime in &mut materialized.runtime {
                strip(&mut runtime.content);
            }
        }
    }
    snapshot.mail.retain(|mail| {
        !agents.contains(&mail.from) && !agents.contains(&mail.to)
    });
}
