//! 合成原文验证稳定身份、pending与实际投影，不打开用户历史或付费服务。
use composition_compat::ComponentValue;
use magumu_context::{PromptInstructionsExt, RecoveryStateExt};
use magumu_run_controller::*;
use serde_json::json;
#[path = "context_recovery/tool_retention.rs"]
mod tool_retention;

fn session(messages: Vec<Message>) -> Session {
    let mut session = Session {
        id: 42,
        messages,
        summaries: vec![],
        context_tokens: 0,
        context_revision: 7,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: "synthetic-project".into(),
            },
            // 故意不同于ordinal，证明引用不靠序号或文本定位。
            next_message: 900,
            ..Default::default()
        },
    };
    synchronize(&mut session).unwrap();
    session
}

fn tool_pair(text: &str) -> Vec<Message> {
    let mut call = Message::text("assistant", "");
    call.calls.push(ToolCall {
        id: "reused-call".into(),
        name: "synthetic.read".into(),
        arguments: json!({"key": text}),
    });
    let mut result = Message::text("tool", text);
    result.call_id = Some("reused-call".into());
    vec![call, result]
}

fn protection(recent_tokens: usize) -> ProjectionProtection {
    ProjectionProtection {
        recent_tokens,
        ..Default::default()
    }
}

#[test]
fn duplicate_content_and_call_ids_expand_exact_owner_and_slot() {
    let messages =
        [tool_pair("same"), tool_pair("same"), tool_pair("different")].concat();
    let session = session(messages);
    let first = &session.recovery.sources[1].reference;
    let second = &session.recovery.sources[3].reference;
    assert_ne!(first.message, second.message);
    assert_eq!(first.call.as_ref().unwrap().owner, 901);
    assert_eq!(second.call.as_ref().unwrap().owner, 903);
    let mut source = session.recovery.sources[4].reference.clone();
    source.part = SourcePart::Call { slot: 0 };
    let page = session
        .recovery
        .expand(&session.messages, &source, 0, 8192)
        .unwrap();
    assert!(page.text.contains("different"));
    let mut stale = source.clone();
    stale.project.id = "other-project".into();
    assert_eq!(
        session.recovery.expand(&session.messages, &stale, 0, 10),
        Err(RecoveryError::MissingSource)
    );
    let mut stale = source.clone();
    stale.digest ^= 1;
    assert_eq!(
        session.recovery.expand(&session.messages, &stale, 0, 10),
        Err(RecoveryError::SourceChanged)
    );
}

#[test]
fn appended_sources_keep_tool_ownership_and_reject_a_partial_batch() {
    let mut messages = tool_pair("工具回执");
    let reply = messages.pop().unwrap();
    let mut state = session(messages);
    let owner = state.recovery.sources[0].clone();
    state.messages.push(reply.clone());
    let mut expected = state.clone();
    synchronize(&mut expected).unwrap();

    magumu_context::register_appended_sources([&mut state]).unwrap();
    assert_eq!(state.recovery.sources, expected.recovery.sources);
    assert_eq!(state.recovery.sources[0], owner);
    assert_eq!(state.recovery.next_message, 902);

    let sources = state.recovery.sources.clone();
    state
        .messages
        .push(Message::text("assistant", "尚未登记的正文"));
    state.messages.push(reply);
    assert_eq!(
        magumu_context::register_appended_sources([&mut state]),
        Err(RecoveryError::SourceChanged)
    );
    assert_eq!(state.recovery.sources, sources);
    assert_eq!(state.recovery.next_message, 902);
}

#[test]
fn bounded_unicode_part_message_and_range_have_stable_continuations() {
    let session = session(vec![
        Message::text("user", "中文🙂重复"),
        Message::text("user", "末尾"),
    ]);
    let mut source = session.recovery.sources[0].reference.clone();
    source.part = SourcePart::Content;
    let page = session
        .recovery
        .expand_range(&session.messages, &source, 2, 0, 3)
        .unwrap();
    assert_eq!(page.pages[0].text, "中文🙂");
    assert_eq!(page.next_source.as_ref().unwrap(), &source);
    assert_eq!(page.next_offset, 3);
    let next = session
        .recovery
        .expand_range(&session.messages, &source, 2, 3, 3)
        .unwrap();
    assert_eq!(next.pages[0].text, "重复");
    assert_eq!(next.pages[1].text, "末");
    assert_eq!(next.next_source.as_ref().unwrap().message, 902);
    assert!(
        session
            .recovery
            .expand(&session.messages, &source, 0, 8193)
            .is_err()
    );
}

#[test]
fn pending_requires_rebuild_permission_durability_and_protection_release() {
    let mut session = session(vec![
        Message::text("user", "OLD_USER_ORIGINAL ".repeat(200)),
        Message::text("assistant", "middle ".repeat(200)),
        Message::text("user", "latest ".repeat(200)),
    ]);
    let source = session.recovery.sources[0].reference.clone();
    let id = session
        .recovery
        .reduce(&session.messages, source.clone(), 7)
        .unwrap();
    assert_eq!(
        session
            .recovery
            .reduce(&session.messages, source.clone(), 7)
            .unwrap(),
        id
    );
    session.recovery.rebuild(
        &session.messages,
        3,
        &protection(1),
        false,
        "cache_kept",
    );
    assert_eq!(
        session.recovery.operations[0].status,
        ProjectionStatus::Pending
    );
    session.recovery.rebuild(
        &session.messages,
        0,
        &protection(1),
        true,
        "not_durable",
    );
    assert_eq!(
        session.recovery.operations[0].status,
        ProjectionStatus::Pending
    );
    session.recovery.rebuild(
        &session.messages,
        3,
        &protection(usize::MAX),
        true,
        "protected",
    );
    assert_eq!(
        session.recovery.operations[0].status,
        ProjectionStatus::Pending
    );
    session.recovery.rebuild(
        &session.messages,
        3,
        &protection(1),
        true,
        "explicit_boundary",
    );
    assert!(matches!(
        session.recovery.operations[0].status,
        ProjectionStatus::Applied { .. }
    ));
    let (projection, _) = ContextBuilder {
        limit: 20000,
        output_reserve: 1000,
        margin: 100,
    }
    .build(&session, "system", "", &[], &DemoModel)
    .unwrap();
    assert!(
        !projection
            .iter()
            .any(|message| message.content.contains("OLD_USER_ORIGINAL"))
    );
    assert!(session.messages[0].content.contains("OLD_USER_ORIGINAL"));
    assert_eq!(
        session
            .recovery
            .search(&session.messages, "ORIGINAL", 10)
            .len(),
        1
    );
    session
        .recovery
        .restore(&source, &session.messages)
        .unwrap();
    let restamped = session
        .recovery
        .reduce(&session.messages, source.clone(), 7)
        .unwrap();
    assert!(
        restamped > id,
        "restoration must not recycle operation identities"
    );
    session.recovery.rebuild(
        &session.messages,
        3,
        &protection(1),
        true,
        "restored_hold",
    );
    assert!(!session.recovery.hidden(source.message));
}

#[test]
fn latest_tool_arc_stays_paired_and_cannot_be_recycled_before_consumption() {
    let mut session =
        session([tool_pair("old"), tool_pair(&"LATEST".repeat(500))].concat());
    let source = session.recovery.sources[3].reference.clone();
    session
        .recovery
        .reduce(&session.messages, source, 7)
        .unwrap();
    session.recovery.rebuild(
        &session.messages,
        4,
        &protection(1),
        true,
        "request",
    );
    assert_eq!(
        session.recovery.operations[0].status,
        ProjectionStatus::Pending
    );
    let (projection, _) = ContextBuilder {
        limit: 30000,
        output_reserve: 1000,
        margin: 100,
    }
    .build(&session, "", "", &[], &DemoModel)
    .unwrap();
    assert_eq!(
        projection
            .iter()
            .filter(|message| !message.calls.is_empty())
            .count(),
        2
    );
    assert_eq!(
        projection
            .iter()
            .filter(|message| message.call_id.is_some())
            .count(),
        2
    );
}

#[test]
fn journal_restart_keeps_queue_sources_and_raw_text_without_tool_replay() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("synthetic.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let mut session = session(vec![
        Message::text("user", "RAW_STAYS"),
        Message::text("user", "tail"),
    ]);
    let source = session.recovery.sources[0].reference.clone();
    session
        .recovery
        .reduce(&session.messages, source.clone(), 7)
        .unwrap();
    snapshot.sessions.insert(42, session);
    journal.append(&snapshot).unwrap();
    drop(journal);
    let (_, restored) = Journal::open(&path).unwrap();
    let session = &restored.sessions[&42];
    assert_eq!(
        session.recovery.operations[0].status,
        ProjectionStatus::Pending
    );
    let page = session
        .recovery
        .expand(&session.messages, &source, 0, 8192)
        .unwrap();
    assert!(page.text.contains("RAW_STAYS"));
    assert!(restored.tools.is_empty());
    let value = session.clone().into_value().unwrap();
    let wire = Session::from_value(value).unwrap();
    assert_eq!(wire.recovery.sources[0].reference, source);
}

#[test]
fn changed_or_missing_original_is_explicit_and_sync_is_atomic() {
    let mut session = session(vec![Message::text("user", "original")]);
    let source = session.recovery.sources[0].reference.clone();
    session.messages[0].content = "changed".into();
    assert_eq!(synchronize(&mut session), Err(RecoveryError::SourceChanged));
    assert_eq!(session.recovery.sources[0].reference, source);
    session.messages.clear();
    assert_eq!(
        session.recovery.expand(&session.messages, &source, 0, 10),
        Err(RecoveryError::MissingSource)
    );
}

#[test]
fn frozen_instruction_sections_have_one_order_and_no_disk_reads() {
    let section = |label: &str| InstructionSection {
        source: format!("synthetic:{label}"),
        digest: format!("digest:{label}"),
        text: label.into(),
    };
    let mut input = PromptInstructions {
        generation: 23,
        host: vec![section("host")],
        global: vec![section("global")],
        project: vec![section("root"), section("nested")],
        role: vec![section("role")],
        append: vec![section("append")],
        skills: vec![section("skills")],
        model: vec![],
        runtime: None,
    };
    let frozen = input.clone();
    input.project[0].text = "new-generation".into();
    assert_eq!(
        frozen.assemble(),
        "host\n\nglobal\n\nroot\n\nnested\n\nrole\n\nappend\n\nskills"
    );
    assert_eq!(frozen.generation, 23);
    assert_eq!(frozen.sources()[2].0, "synthetic:root");
    let value = frozen.into_value().unwrap();
    assert_eq!(
        PromptInstructions::from_value(value).unwrap().generation,
        23
    );
}
