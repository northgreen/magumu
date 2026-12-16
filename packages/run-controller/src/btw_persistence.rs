//! BTW 状态投影与排空后的关联数据回收。
use crate::{Error, Id, Result, Session, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

/// 持久状态保留普通执行；BTW 及其注入的运行数据仅存在于内存。
pub(crate) fn persistent(snapshot: &Snapshot) -> Snapshot {
    let mut projected = snapshot.clone();
    retain_persistent(&mut projected);
    projected
}

/// Clone checkpoint metadata without cloning archived message bodies.
/// Bases refer to the preceding write in the Journal's FIFO queue.
pub(crate) fn persistent_tail(
    snapshot: &mut Snapshot,
    bases: &BTreeMap<Id, usize>,
) -> Result<Snapshot> {
    let ephemeral: BTreeSet<_> = snapshot
        .subagents
        .values()
        .filter(|domain| domain.read_only)
        .map(|domain| domain.agent.session)
        .collect();
    let sessions = snapshot
        .sessions
        .iter()
        .filter(|(id, _)| !ephemeral.contains(id))
        .map(|(&id, session)| {
            let base = bases.get(&id).copied().unwrap_or_default();
            let tail = session.messages.get(base..).ok_or_else(|| {
                Error::Protocol(format!("检查点会话 {id} 的原文前缀缩短"))
            })?;
            Ok((
                id,
                Session {
                    id: session.id,
                    messages: tail.to_vec(),
                    summaries: session.summaries.clone(),
                    context_tokens: session.context_tokens,
                    context_revision: session.context_revision,
                    recovery: session.recovery.clone(),
                },
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    // The Actor is the sole owner and does not yield while preparing the write.
    let original = std::mem::take(&mut snapshot.sessions);
    let mut projected = snapshot.clone();
    snapshot.sessions = original;
    projected.sessions = sessions;
    retain_persistent(&mut projected);
    Ok(projected)
}

/// The next write is based on the previous accepted write in FIFO order.
pub(crate) fn message_heads(
    snapshot: &Snapshot,
    bases: Option<&BTreeMap<Id, usize>>,
) -> BTreeMap<Id, usize> {
    let ephemeral: BTreeSet<_> = snapshot
        .subagents
        .values()
        .filter(|domain| domain.read_only)
        .map(|domain| domain.agent.session)
        .collect();
    snapshot
        .sessions
        .iter()
        .filter(|(id, _)| !ephemeral.contains(id))
        .map(|(&id, session)| {
            let base =
                bases.and_then(|bases| bases.get(&id)).copied().unwrap_or(0);
            (id, base + session.messages.len())
        })
        .collect()
}

fn retain_persistent(snapshot: &mut Snapshot) {
    snapshot.components.clear();
    remove(snapshot, None);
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
