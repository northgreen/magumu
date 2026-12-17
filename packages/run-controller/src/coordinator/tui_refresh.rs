use crate::{
    CollaborationVisibilitySnapshotExt, Error, Id, Message, Result, RunState,
    Session, Snapshot, SourceEntry, SourcePart, ToolExecution,
};
use std::collections::{BTreeMap, BTreeSet};

const PAGED_TOOL_PREVIEW_BYTES: usize = 4096;

pub(super) fn project(
    snapshot: &mut Snapshot,
    confirmed: &BTreeMap<Id, usize>,
) -> Snapshot {
    let sessions = snapshot
        .sessions
        .iter()
        .map(|(&id, session)| {
            let head = confirmed.get(&id).copied().unwrap_or_default();
            (id, display_session(session, head))
        })
        .collect();
    let tools = display_tools(snapshot, confirmed);
    // The Actor does not yield; only the detached display copy changes.
    let original = std::mem::take(&mut snapshot.sessions);
    let original_tools = std::mem::take(&mut snapshot.tools);
    let original_runs = std::mem::take(&mut snapshot.runs);
    let original_interactions = std::mem::take(&mut snapshot.interactions);
    let mut display = snapshot.clone();
    snapshot.sessions = original;
    snapshot.tools = original_tools;
    snapshot.interactions = original_interactions;
    snapshot.runs = original_runs;
    display.runs = super::tui_run::display_runs(snapshot);
    display.sessions = sessions;
    display.tools = tools;
    display.interactions = snapshot
        .interactions
        .iter()
        .filter(|(_, item)| !item.expired && item.answer.is_none())
        .map(|(&id, item)| (id, item.clone()))
        .collect();
    display
}

fn display_tools(
    snapshot: &Snapshot,
    confirmed: &BTreeMap<Id, usize>,
) -> Vec<ToolExecution> {
    if confirmed.is_empty() {
        return snapshot.tools.clone();
    }
    let mut execution_keys = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for tool in &snapshot.tools {
        let key = (tool.run, tool.id.as_str());
        if !execution_keys.insert(key) {
            duplicates.insert(key);
        }
    }
    let interaction_runs: BTreeSet<_> = snapshot
        .interactions
        .values()
        .map(|item| item.run)
        .collect();
    let last_runs: BTreeMap<_, _> = snapshot
        .runs
        .values()
        .filter(|run| {
            snapshot.agents.get(&run.agent).is_some_and(|agent| {
                snapshot
                    .run_sessions
                    .get(&run.id)
                    .is_none_or(|session| *session == agent.session)
            })
        })
        .map(|run| (run.agent, run.id))
        .collect();
    let mut seen_agents = BTreeSet::new();
    let mut session_messages = BTreeMap::new();
    let mut display: Vec<_> = snapshot
        .tools
        .iter()
        .rev()
        .filter(|tool| {
            // F5 without a card selection uses the last tool for the agent.
            let latest_tool = seen_agents.insert(tool.agent);
            latest_tool
                || last_runs.get(&tool.agent) == Some(&tool.run)
                || interaction_runs.contains(&tool.run)
                || duplicates.contains(&(tool.run, tool.id.as_str()))
                || !archived_tool(
                    snapshot,
                    confirmed,
                    tool,
                    &mut session_messages,
                )
        })
        .cloned()
        .collect();
    display.reverse();
    display
}

#[derive(Default)]
struct ToolMessages<'a> {
    runs: BTreeMap<Id, Vec<(usize, &'a Message)>>,
    legacy_ids: BTreeSet<&'a str>,
}

impl<'a> ToolMessages<'a> {
    fn new(session: &'a Session) -> Self {
        let mut index = Self::default();
        for (ordinal, message) in session.messages.iter().enumerate() {
            if let Some(run) = message.run {
                index.runs.entry(run).or_default().push((ordinal, message));
            } else {
                index.legacy_ids.extend(message.call_id.as_deref());
                index
                    .legacy_ids
                    .extend(message.calls.iter().map(|call| call.id.as_str()));
            }
        }
        index
    }
}

fn archived_tool<'a>(
    snapshot: &'a Snapshot,
    confirmed: &BTreeMap<Id, usize>,
    tool: &ToolExecution,
    session_messages: &mut BTreeMap<Id, ToolMessages<'a>>,
) -> bool {
    // An oversized output already bypasses the snapshot-backed paged card.
    if tool.name == "fs.patch"
        || tool.tool_session.is_none()
        || tool.tool_generation == 0
        || tool.id.len() > 1024
        || tool.state != "completed"
        || tool.error.is_some()
        || tool.finished_ms.is_none()
        || !tool.output.as_ref().is_some_and(oversized_output)
    {
        return false;
    }
    let Some(run) = snapshot.runs.get(&tool.run) else {
        return false;
    };
    if run.agent != tool.agent || run.state != RunState::Completed {
        return false;
    }
    let Some(agent) = snapshot.agents.get(&tool.agent) else {
        return false;
    };
    if snapshot.run_sessions.get(&tool.run) != Some(&agent.session) {
        return false;
    }
    let Some(session) = snapshot.sessions.get(&agent.session) else {
        return false;
    };
    let end = paged_end(
        session,
        confirmed.get(&agent.session).copied().unwrap_or_default(),
    );
    if end == 0 {
        return false;
    }
    let messages = session_messages
        .entry(session.id)
        .or_insert_with(|| ToolMessages::new(session));
    // Removing a record can change a legacy ID-only binding.
    if messages.legacy_ids.contains(tool.id.as_str()) {
        return false;
    }
    let Some(run_messages) = messages.runs.get(&tool.run) else {
        return false;
    };
    let mut owner = None;
    let mut result = None;
    for &(ordinal, message) in run_messages {
        let same_id = message.call_id.as_deref() == Some(tool.id.as_str());
        let calls = message
            .calls
            .iter()
            .enumerate()
            .filter(|(_, call)| call.id == tool.id);
        let Some(source) =
            archived_source(snapshot, session, tool.agent, ordinal, end)
        else {
            return false;
        };
        for (slot, call) in calls {
            if message.role != "assistant"
                || call.name != tool.name
                || call.arguments != tool.arguments
                || owner.replace((source, slot)).is_some()
            {
                return false;
            }
        }
        if same_id
            && (message.role != "tool" || result.replace(source).is_some())
        {
            return false;
        }
    }
    let (Some((owner, slot)), Some(result)) = (owner, result) else {
        return false;
    };
    owner.ordinal < result.ordinal
        && owner.reference.message < result.reference.message
        && result.reference.call.as_ref().is_some_and(|anchor| {
            anchor.owner == owner.reference.message
                && anchor.slot == slot
                && anchor.provider_id == tool.id
        })
}

fn archived_source<'a>(
    snapshot: &Snapshot,
    session: &'a Session,
    agent: Id,
    ordinal: usize,
    end: usize,
) -> Option<&'a SourceEntry> {
    let source = paged_source(session, ordinal, end)?;
    let id = source.reference.message;
    let sources = &session.recovery.sources;
    let index = sources
        .binary_search_by_key(&id, |entry| entry.reference.message)
        .ok()?;
    (index == ordinal
        && (index == 0 || sources[index - 1].reference.message < id)
        && sources
            .get(index + 1)
            .is_none_or(|next| next.reference.message > id)
        && !session.recovery.deleted_sources.contains(&id)
        && snapshot.collaboration_source_allowed(agent, session.id, ordinal))
    .then_some(source)
}

fn oversized_output(output: &serde_json::Value) -> bool {
    // Count a lower bound on JSON bytes without serializing a large string.
    fn charge(value: &serde_json::Value, budget: &mut usize) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        match value {
            serde_json::Value::String(text) => {
                *budget = budget.checked_sub(text.len())?;
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    charge(item, budget)?;
                }
            }
            serde_json::Value::Object(fields) => {
                for (key, item) in fields {
                    *budget = budget.checked_sub(key.len())?;
                    charge(item, budget)?;
                }
            }
            _ => {}
        }
        Some(())
    }
    let mut budget = PAGED_TOOL_PREVIEW_BYTES;
    charge(output, &mut budget).is_none()
}

fn paged_end(session: &Session, confirmed: usize) -> usize {
    if session.recovery.project.id.is_empty() {
        return 0;
    }
    confirmed.min(session.messages.len().saturating_sub(8))
}

fn paged_source(
    session: &Session,
    ordinal: usize,
    end: usize,
) -> Option<&SourceEntry> {
    if ordinal >= end {
        return None;
    }
    session.recovery.sources.get(ordinal).filter(|entry| {
        entry.ordinal == ordinal
            && entry.reference.session == session.id
            && entry.reference.project == session.recovery.project
            && entry.reference.part == SourcePart::Message
    })
}

fn display_session(session: &Session, confirmed: usize) -> Session {
    let end = paged_end(session, confirmed);
    if end == 0 {
        return session.clone();
    }
    let messages = session
        .messages
        .iter()
        .enumerate()
        .map(|(ordinal, message)| {
            if paged_source(session, ordinal, end).is_none() {
                return message.clone();
            }
            let Message {
                blocks,
                replay: _,
                recorded_at_ms,
                run,
                finish,
                role,
                content: _,
                calls,
                call_id,
            } = message;
            Message {
                blocks: blocks.clone(),
                // Provider replay belongs to execution, not historical display.
                replay: None,
                recorded_at_ms: *recorded_at_ms,
                run: *run,
                finish: finish.clone(),
                role: role.clone(),
                content: String::new(),
                calls: calls.clone(),
                call_id: call_id.clone(),
            }
        })
        .collect();
    Session {
        id: session.id,
        messages,
        summaries: session.summaries.clone(),
        context_tokens: session.context_tokens,
        context_revision: session.context_revision,
        recovery: display_recovery(&session.recovery),
    }
}

fn display_recovery(recovery: &crate::RecoveryState) -> crate::RecoveryState {
    // Paging and summary details use these fields; recovery operations and
    // Historian layers belong to the execution side.
    crate::RecoveryState {
        project: recovery.project.clone(),
        deleted_sources: recovery.deleted_sources.clone(),
        revision: recovery.revision,
        stats: recovery.stats.clone(),
        materialized: recovery.materialized.as_ref().map(summary_view),
        ..Default::default()
    }
}

fn summary_view(
    view: &crate::ContextMaterialization,
) -> crate::ContextMaterialization {
    // Keep the summary inspector's payload; replay entries stay in the Actor.
    crate::ContextMaterialization {
        format_version: view.format_version,
        system: Message::text("system", ""),
        epoch: view.epoch,
        model: view.model.clone(),
        project: view.project.clone(),
        system_digest: view.system_digest,
        tools_digest: view.tools_digest,
        selection_digest: view.selection_digest,
        budget: view.budget,
        source_count: view.source_count,
        source_digest: view.source_digest,
        visibility_digest: view.visibility_digest,
        summaries_digest: view.summaries_digest,
        summaries_count: view.summaries_count,
        compartments_count: view.compartments_count,
        baseline_summaries_count: view.baseline_summaries_count,
        baseline_compartments_count: view.baseline_compartments_count,
        m0: view.m0.clone(),
        m1: view.m1.clone(),
        entries: Vec::new(),
        runtime: Vec::new(),
        last_used_ms: view.last_used_ms,
        folded_tokens: view.folded_tokens,
        reason: view.reason,
    }
}

pub(super) fn messages(
    snapshot: &Snapshot,
    sequence: u64,
    agent: Id,
    offset: usize,
    limit: usize,
    max_bytes: usize,
) -> Result<Vec<Message>> {
    if snapshot.sequence != sequence {
        return Err(Error::Conflict {
            expected: sequence,
            actual: snapshot.sequence,
        });
    }
    if !(1..=100).contains(&limit) {
        return Err(Error::InvalidArguments(
            "内容读取limit必须为1..100".into(),
        ));
    }
    let agent = snapshot
        .agents
        .get(&agent)
        .ok_or_else(|| Error::Unknown("agent".into()))?;
    let session = snapshot
        .sessions
        .get(&agent.session)
        .ok_or_else(|| Error::Unknown("session".into()))?;
    let start = offset.min(session.messages.len());
    let end = start.saturating_add(limit).min(session.messages.len());
    let page = &session.messages[start..end];
    check_message_budget(page, max_bytes)?;
    for ordinal in start..end {
        if !snapshot.collaboration_source_allowed(agent.id, session.id, ordinal)
        {
            return Err(Error::PermissionDenied("来源当前不可见".into()));
        }
        if session.recovery.sources.get(ordinal).is_some_and(|source| {
            session
                .recovery
                .deleted_sources
                .contains(&source.reference.message)
        }) {
            return Err(Error::Recovery(crate::RecoveryError::SourceDeleted));
        }
    }
    Ok(page.to_vec())
}

fn check_message_budget(page: &[Message], mut remaining: usize) -> Result<()> {
    for message in page {
        remaining = remaining
            .checked_sub(crate::compute_payload::capacity(message))
            .ok_or_else(|| {
                crate::compute_error::map(
                    composition_compat::Error::PayloadTooLarge,
                )
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Interaction, InteractionKind, RecoveryState, ToolCall};

    fn approval(id: Id, run: Id) -> Interaction {
        Interaction {
            id,
            agent: 1,
            task: 2,
            run,
            lease: 4,
            kind: InteractionKind::Approval {
                tool: "read".into(),
                arguments: serde_json::json!({"path": "fixture"}),
            },
            answer: None,
            expired: false,
        }
    }

    #[test]
    fn display_keeps_pending_interactions_in_id_order_and_preserves_actor() {
        let mut answered = approval(11, 3);
        answered.answer = Some("true".into());
        let mut expired = approval(13, 3);
        expired.expired = true;
        let mut snapshot = Snapshot {
            interactions: BTreeMap::from([
                (14, approval(14, 3)),
                (11, answered),
                (13, expired),
                (10, approval(10, 3)),
            ]),
            ..Snapshot::default()
        };
        let original = serde_json::to_value(&snapshot.interactions).unwrap();

        let display = project(&mut snapshot, &BTreeMap::new());

        assert!(display.interactions.keys().copied().eq([10, 14]));
        for id in [10, 14] {
            assert_eq!(
                serde_json::to_value(&display.interactions[&id]).unwrap(),
                original[id.to_string().as_str()],
            );
        }
        assert_eq!(
            serde_json::to_value(&snapshot.interactions).unwrap(),
            original,
        );
    }

    #[tokio::test]
    async fn display_keeps_only_the_requests_used_for_status() {
        tokio::task::LocalSet::new().run_until(verify_request_facts()).await;
    }

    async fn verify_request_facts() {
        let root = tempfile::tempdir().unwrap();
        let (mut engine, _, _registrations) =
            crate::approval::regressions::fixture(root.path());
        let snapshot = &mut engine.snapshot;
        let model = snapshot.agents[&1].model.clone();
        let run = snapshot.runs.get_mut(&3).unwrap();
        let records = [(model.as_str(), 1), (model.as_str(), 2), ("other", 3)];
        run.requests.extend(records.map(|(model, revision)| {
            crate::RequestRecord {
                thinking: None,
                parent_request: None,
                failure: None,
                selection: Default::default(),
                context_usage: None,
                usage: None,
                instructions: None,
                finish: None,
                model: model.into(),
                system_prompt: "frozen prompt".repeat(128),
                tools: Default::default(),
                context_revision: revision,
                runtime_context: "frozen runtime".into(),
            }
        }));

        let display = project(snapshot, &BTreeMap::new());
        let requests = &display.runs[&3].requests;
        assert!(requests.iter().map(|r| r.context_revision).eq([2, 3]));
        assert!(requests.iter().all(|request| {
            request.system_prompt.is_empty() && request.runtime_context.is_empty()
        }));
        assert_eq!(snapshot.runs[&3].requests.len(), 3);
        assert!(!snapshot.runs[&3].requests[0].system_prompt.is_empty());
    }

    #[tokio::test]
    async fn refresh_skips_large_confirmed_tool_and_keeps_exact_f5_record() {
        use magumu_session_api::history_access::{
            HistoryReadCheck, HistoryToolLookup,
        };

        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                let snapshot = &mut engine.snapshot;
                let session_id = snapshot.agents[&1].session;
                let mut archived = ToolExecution {
                    tool_session: Some("original-registration".into()),
                    tool_generation: 7,
                    approval: None,
                    id: "old-call".into(),
                    run: 3,
                    agent: 1,
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "fixture"}),
                    state: "completed".into(),
                    output: None,
                    error: None,
                    progress: "done".into(),
                    started_ms: 6,
                    finished_ms: Some(10),
                };
                let mut old_owner = Message::text("assistant", "");
                old_owner.run = Some(archived.run);
                old_owner.calls.push(ToolCall {
                    id: archived.id.clone(),
                    name: archived.name.clone(),
                    arguments: archived.arguments.clone(),
                });
                let mut old_result = Message::text("tool", "stored preview");
                old_result.run = old_owner.run;
                old_result.call_id = Some(archived.id.clone());
                let mut session = Session {
                    id: session_id,
                    messages: [old_owner, old_result]
                        .into_iter()
                        .chain((0..8).map(|_| Message::text("user", "tail")))
                        .collect(),
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                    recovery: RecoveryState::default(),
                };
                session.recovery.project.id = "persisted".into();
                snapshot.sessions.insert(session_id, session);
                crate::journal::register_appended_sources(snapshot).unwrap();
                let source =
                    snapshot.sessions[&session_id].recovery.sources[1].clone();

                let mut live_run = snapshot.runs[&archived.run].clone();
                live_run.id = 9;
                snapshot.runs.get_mut(&archived.run).unwrap().state =
                    RunState::Completed;
                snapshot.runs.insert(live_run.id, live_run);
                snapshot
                    .run_sessions
                    .extend([(3, session_id), (9, session_id)]);
                let live = ToolExecution {
                    run: 9,
                    id: "live-call".into(),
                    error: Some(Error::PermissionDenied(
                        "exact live error".into(),
                    )),
                    state: "failed".into(),
                    output: None,
                    started_ms: 20,
                    finished_ms: Some(32),
                    ..archived.clone()
                };
                archived.output = Some(serde_json::json!({
                    "text": "x".repeat(16 * 1024 * 1024),
                }));
                snapshot.tools.extend([archived.clone(), live.clone()]);
                let head = BTreeMap::from([(session_id, 2)]);

                assert_eq!(
                    project(snapshot, &BTreeMap::from([(session_id, 1)])).tools,
                    snapshot.tools
                );
                snapshot.tools.push(ToolExecution {
                    run: archived.run,
                    id: archived.id.clone(),
                    ..live.clone()
                });
                assert_eq!(project(snapshot, &head).tools, snapshot.tools);
                snapshot.tools.pop().unwrap();

                let latest = snapshot.tools.pop().unwrap();
                assert_eq!(project(snapshot, &head).tools, snapshot.tools);
                snapshot.tools.push(latest);

                let session = snapshot.sessions.get_mut(&session_id).unwrap();
                let owner = session.recovery.sources[0].reference.message;
                session.recovery.deleted_sources.push(owner);
                assert_eq!(project(snapshot, &head).tools, snapshot.tools);
                snapshot
                    .sessions
                    .get_mut(&session_id)
                    .unwrap()
                    .recovery
                    .deleted_sources
                    .pop()
                    .unwrap();

                let display = project(snapshot, &head);
                assert_eq!(display.tools, [live]);
                assert_eq!(snapshot.tools[0], archived);
                assert!(
                    display.sessions[&session_id].recovery.sources.is_empty()
                );
                assert_eq!(
                    snapshot.sessions[&session_id].recovery.sources[1],
                    source
                );
                assert_eq!(
                    display.sessions[&session_id].messages[1].call_id,
                    Some(archived.id.clone())
                );
                assert!(
                    display.sessions[&session_id].messages[1]
                        .content
                        .is_empty()
                );

                for (answer, expired) in
                    [(Some("true".into()), false), (None, true)]
                {
                    let mut interaction = approval(42, archived.run);
                    interaction.answer = answer;
                    interaction.expired = expired;
                    snapshot.interactions.insert(interaction.id, interaction);
                    let display = project(snapshot, &head);
                    assert!(!display.interactions.contains_key(&42));
                    assert_eq!(display.tools, snapshot.tools);
                    snapshot.interactions.remove(&42).unwrap();
                }

                let grant = engine
                    .history_read_grant(&HistoryReadCheck {
                        agent: archived.agent,
                        expected: None,
                        sources: vec![],
                    })
                    .unwrap();
                let detail = engine
                    .history_tool_record(HistoryToolLookup {
                        grant,
                        result: source,
                    })
                    .unwrap()
                    .unwrap();
                assert_eq!(detail.execution, archived);
                engine.client.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn explicit_page_checks_revision_and_tombstones() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (mut engine, _, _registrations) =
                    crate::approval::regressions::fixture(root.path());
                let snapshot = &mut engine.snapshot;
                snapshot.sequence = 7;
                let session_id = snapshot.agents[&1].session;
                snapshot.sessions.insert(
                    session_id,
                    Session {
                        id: session_id,
                        messages: vec![Message::text("user", "原文")],
                        summaries: vec![],
                        context_tokens: 0,
                        context_revision: 0,
                        recovery: RecoveryState {
                            project: crate::ProjectIdentity {
                                id: "persisted".into(),
                            },
                            ..Default::default()
                        },
                    },
                );
                crate::journal::register_appended_sources(snapshot).unwrap();
                assert!(matches!(
                    messages(snapshot, 6, 1, 0, 1, 4096),
                    Err(Error::Conflict {
                        expected: 6,
                        actual: 7
                    })
                ));
                let original = messages(snapshot, 7, 1, 0, 1, 4096).unwrap();
                assert_eq!(original[0].content, "原文");
                let session = snapshot.sessions.get_mut(&session_id).unwrap();
                let source = session.recovery.sources[0].reference.message;
                session.recovery.deleted_sources.push(source);
                assert_eq!(
                    messages(snapshot, 7, 1, 0, 1, 4096),
                    Err(Error::Recovery(crate::RecoveryError::SourceDeleted)),
                );
                engine.client.shutdown().await.unwrap();
            })
            .await;
    }

    #[test]
    fn explicit_page_budget_counts_all_messages_before_copying() {
        let page = [
            Message::text("user", "一"),
            Message::text("assistant", "二"),
        ];
        let size = page.iter().map(crate::compute_payload::capacity).sum();
        assert_eq!(check_message_budget(&page, size), Ok(()));
        assert_eq!(
            check_message_budget(&page, size - 1),
            Err(crate::compute_error::map(
                composition_compat::Error::PayloadTooLarge
            )),
        );
        assert_eq!(check_message_budget(&[], 0), Ok(()));
    }

    #[test]
    fn summary_display_preserves_visible_text_without_replay() {
        let original: crate::ContextMaterialization =
            serde_json::from_value(serde_json::json!({
                "format_version": 3,
                "system": Message::text("system", "execution instructions"),
                "epoch": 4,
                "model": "local",
                "project": "history",
                "system_digest": 1,
                "tools_digest": 2,
                "budget": 4096,
                "source_count": 8,
                "source_digest": 3,
                "visibility_digest": 4,
                "summaries_digest": 5,
                "summaries_count": 1,
                "compartments_count": 0,
                "baseline_summaries_count": 1,
                "baseline_compartments_count": 0,
                "m0": "基础摘要",
                "m1": "近期摘要",
                "entries": [{
                    "ordinal": 0,
                    "projected": Message::text("user", "old message"),
                }],
                "runtime": [{"position": 3, "content": "execution state"}],
                "last_used_ms": 6,
                "folded_tokens": 1024,
                "reason": "initial",
            }))
            .unwrap();

        let display = summary_view(&original);

        assert_eq!(display.m0, original.m0);
        assert_eq!(display.m1, original.m1);
        assert_eq!(display.epoch, original.epoch);
        assert_eq!(display.source_count, original.source_count);
        assert_eq!(display.reason, original.reason);
        assert!(display.system.content.is_empty());
        assert!(display.entries.is_empty());
        assert!(display.runtime.is_empty());
        assert_eq!(original.entries.len(), 1);
        assert_eq!(original.runtime.len(), 1);
    }

    #[test]
    fn display_omits_only_confirmed_paged_text_and_keeps_original_ordinals() {
        let mut archived = Session {
            id: 7,
            messages: (0..16)
                .map(|ordinal| {
                    Message::text("assistant", format!("body {ordinal}"))
                })
                .collect(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 1,
            recovery: RecoveryState::default(),
        };
        archived.recovery.project.id = "persisted".into();
        archived
            .recovery
            .knowledge_publications
            .push("handoff".into());
        archived.messages[0].run = Some(41);
        archived.messages[0].replay = Some(crate::ModelReplay {
            domain: "test".into(),
            items: vec![serde_json::json!({"text": "provider replay"})],
            summary: vec![],
        });
        archived.messages[0].calls.push(ToolCall {
            id: "provider-call".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path":"example"}),
        });
        let mut memory = archived.clone();
        memory.id = 8;
        memory.recovery.project.id.clear();
        let mut btw = archived.clone();
        btw.id = 9;
        let mut state = Snapshot {
            sessions: BTreeMap::from([(7, archived), (8, memory), (9, btw)]),
            ..Default::default()
        };
        crate::journal::register_appended_sources(&mut state).unwrap();
        let view = project(&mut state, &BTreeMap::from([(7, 4), (8, 4)]));
        let original = &state.sessions[&7];
        let display = &view.sessions[&7];
        assert_eq!(display.messages.len(), original.messages.len());
        assert!(display.recovery.sources.is_empty());
        assert_eq!(original.recovery.sources.len(), original.messages.len());
        assert!(display.recovery.knowledge_publications.is_empty());
        assert_eq!(original.recovery.knowledge_publications, ["handoff"]);
        assert_eq!(display.messages[0].calls, original.messages[0].calls);
        assert_eq!(display.messages[0].run, Some(41));
        assert!(display.messages[0].replay.is_none());
        assert!(original.messages[0].replay.is_some());
        assert!(
            display.messages[..4]
                .iter()
                .all(|message| message.content.is_empty())
        );
        assert_eq!(&display.messages[4..], &original.messages[4..]);
        assert_eq!(original.messages[0].content, "body 0");
        for id in [8, 9] {
            assert_eq!(
                view.sessions[&id].messages,
                state.sessions[&id].messages
            );
        }
        let confirmed = project(&mut state, &BTreeMap::from([(7, 16)]));
        assert_eq!(confirmed.sessions[&7].messages[8].content, "body 8");
    }
}
