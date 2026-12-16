//! 实体 Journal 的持久确认与运行恢复回归。
use super::*;
use magumu_tasks::TaskBudgetExt;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn unfinished_tools_recover_without_losing_actual_return_time(
        state in prop::sample::select(vec![
            "running", "awaiting_approval", "awaiting_resource",
            "awaiting_batch",
        ]),
        finished_ms in prop::option::of(1u64..1_000_000),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        snapshot.tools.push(crate::ToolExecution {
            tool_session: None, tool_generation: 0, approval: None,
            id: "returned".into(), run: 1, agent: 1,
            name: "test.batch".into(), arguments: serde_json::json!({}),
            state: state.into(), output: None, error: None,
            progress: String::new(), started_ms: 1, finished_ms,
        });
        journal.append(&snapshot).unwrap();
        let durable = Journal::read_latest(&path).unwrap();
        prop_assert_eq!(durable.tools[0].state.as_str(), state);
        prop_assert_eq!(durable.tools[0].finished_ms, finished_ms);
        drop(journal);
        let (_, restored) = Journal::open(&path).unwrap();
        let tool = &restored.tools[0];
        prop_assert_eq!(tool.state.as_str(), "interrupted");
        prop_assert!(tool.finished_ms.is_some());
        if let Some(actual) = finished_ms {
            prop_assert_eq!(tool.finished_ms, Some(actual));
        }
        prop_assert_eq!(&tool.output, &None);
        prop_assert_eq!(&tool.error, &None);
    }

    #[test]
    fn changed_roots_are_durable_and_identical_appends_keep_generation(
        content in "[a-z\"\\\\\n中]{0,128}",
        sequence in 1u64..1000,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        let generation = Journal::durable_generation(&path).unwrap();
        snapshot.sequence = sequence;
        snapshot.notices.push(content);
        journal.append(&snapshot).unwrap();
        let written = Journal::durable_generation(&path).unwrap();
        prop_assert!(written > generation);
        let saved = Journal::read_latest(&path).unwrap();
        prop_assert_eq!(saved.sequence, sequence);
        prop_assert_eq!(&saved.notices, &snapshot.notices);
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(Journal::durable_generation(&path).unwrap(), written);
        prop_assert!(!path.exists());
        drop(journal);
        let (_, restored) = Journal::open(&path).unwrap();
        prop_assert_eq!(restored.notices, snapshot.notices);
        prop_assert_eq!(Journal::durable_generation(&path).unwrap(), written);
    }

    #[test]
    fn recovery_preserves_original_messages_and_task_budget(
        content in "[a-z\"\\\\\n中]{0,128}",
        state in prop::sample::select(vec![
            crate::TaskState::Queued, crate::TaskState::Blocked,
            crate::TaskState::Running, crate::TaskState::AwaitingInput,
            crate::TaskState::Pausing, crate::TaskState::Cancelling,
        ]),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        add_task(&mut snapshot, &content, state.clone());
        journal.append(&snapshot).unwrap();
        let durable = Journal::read_latest(&path).unwrap();
        prop_assert_eq!(&durable.tasks[&2].state, &state);
        drop(journal);
        let (_, restored) = Journal::open(&path).unwrap();
        let expected = if matches!(
            state, crate::TaskState::Queued | crate::TaskState::Blocked,
        ) {
            crate::TaskState::Paused
        } else {
            crate::TaskState::Interrupted
        };
        prop_assert_eq!(&restored.tasks[&2].state, &expected);
        prop_assert_eq!(restored.tasks[&2].revision, 1);
        prop_assert_eq!(restored.sessions[&1].messages[0].content.as_str(),
            content.as_str());
        prop_assert_eq!(restored.tasks[&2].budget.max_model_requests, Some(32));
        prop_assert_eq!(restored.tasks[&2].budget.max_input_tokens, None);
        prop_assert_eq!(restored.tasks[&2].budget.max_output_tokens, None);
        prop_assert_eq!(restored.tasks[&2].budget.max_tool_calls, None);
    }
}

fn add_task(snapshot: &mut Snapshot, text: &str, state: crate::TaskState) {
    snapshot.sessions.insert(
        1,
        crate::Session {
            id: 1,
            recovery: Default::default(),
            messages: vec![crate::Message::text("user", text)],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    snapshot.tasks.insert(
        2,
        crate::Task {
            budget: crate::TaskBudget::default().freeze(Some(32)).unwrap(),
            usage: crate::TaskUsage::default(),
            completion: None,
            acceptance: String::new(),
            parent: None,
            dependencies: vec![],
            execution: crate::Execution {
                blocks: vec![],
                id: 2,
                title: "restored".into(),
                assigned: None,
                state,
                revision: 0,
                lease: 0,
                attempts: vec![],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
                handoff_ceilings: Default::default(),
            },
        },
    );
}

#[test]
fn legacy_task_with_omitted_budget_keeps_messages_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let mut snapshot = Snapshot::default();
    add_task(
        &mut snapshot,
        "never lose this constraint",
        crate::TaskState::Queued,
    );
    let mut value = serde_json::to_value(&snapshot).unwrap();
    value["tasks"]["2"]
        .as_object_mut()
        .unwrap()
        .remove("budget");
    let bytes = format!("{value}\n").into_bytes();
    std::fs::write(&path, &bytes).unwrap();
    let (_, restored) = Journal::open(&path).unwrap();
    assert_eq!(restored.tasks[&2].state, crate::TaskState::Paused);
    assert_eq!(restored.tasks[&2].budget.max_model_requests, None);
    assert_eq!(restored.tasks[&2].budget.max_input_tokens, None);
    assert_eq!(restored.tasks[&2].budget.max_output_tokens, None);
    assert_eq!(restored.tasks[&2].budget.max_tool_calls, None);
    assert_eq!(
        restored.sessions[&1].messages[0].content,
        "never lose this constraint"
    );
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn reopen_retains_indexed_message_bytes_and_commits_recovery_metadata() {
    use sha2::{Digest, Sha256};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    add_task(&mut snapshot, "原始请求", crate::TaskState::Running);
    let session = snapshot.sessions.get_mut(&1).unwrap();
    session.recovery.project.id = "test-project".into();
    magumu_context::synchronize(session).unwrap();
    let message = session.messages[0].clone();
    journal.append(&snapshot).unwrap();
    let old_root = journal.entity_view().unwrap();

    let mut bytes = serde_json::to_vec(&message).unwrap();
    bytes.push(b' ');
    let digest = Sha256::digest(&bytes).to_vec();
    let connection = journal.database.as_ref().unwrap().connection();
    let fixture = connection.unchecked_transaction().unwrap();
    fixture
        .execute(
            "UPDATE entities SET fingerprint=?1, bytes=?2
             WHERE namespace='session.messages'",
            params![digest, bytes.len()],
        )
        .unwrap();
    fixture
        .execute(
            "UPDATE entity_chunks SET body=?1
             WHERE namespace='session.messages'",
            [&bytes],
        )
        .unwrap();
    fixture.commit().unwrap();
    drop(journal);

    let (journal, restored) = Journal::open(&path).unwrap();
    let durable = Journal::read_latest(&path).unwrap();
    assert_eq!(restored.sessions[&1].messages[0].content, message.content);
    assert_eq!(durable.sessions[&1].messages[0].content, message.content);
    assert_eq!(restored.tasks[&2].state, crate::TaskState::Interrupted);
    assert_eq!(durable.tasks[&2].state, crate::TaskState::Interrupted);
    let current_root = journal.entity_view().unwrap();
    assert_eq!(current_root.generation, old_root.generation + 1);
    let connection = journal.database.as_ref().unwrap().connection();
    let stored: Vec<u8> = connection
        .query_row(
            "SELECT body FROM entity_chunks
             WHERE namespace='session.messages'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, bytes);
    let versions: u64 = connection
        .query_row(
            "SELECT count(*) FROM entity_versions
             WHERE namespace='session.messages'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(versions, 1);
}

#[test]
fn reopen_archives_a_legacy_prefix_with_registered_sources() {
    use magumu_session_api::history::HistoryScope;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let mut snapshot = Snapshot::default();
    add_task(&mut snapshot, "旧档原文", crate::TaskState::Completed);
    let session = snapshot.sessions.get_mut(&1).unwrap();
    session.recovery.project.id = "test-project".into();
    magumu_context::synchronize(session).unwrap();
    let scope = HistoryScope {
        project: session.recovery.project.id.clone(),
        session: session.id,
    };
    let source = session.recovery.sources[0].clone();
    write_snapshot(std::fs::File::create(&path).unwrap(), &snapshot).unwrap();

    let (journal, restored) = Journal::open(&path).unwrap();
    assert_eq!(restored.sessions[&1].recovery.sources, vec![source]);
    assert!(journal.history().unwrap().latest(&scope).is_ok());
}

#[test]
fn reopen_indexes_a_legacy_tail_without_changing_existing_sources() {
    use magumu_session_api::history::{BodyField, HistoryScope, PageBudget};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    add_task(&mut snapshot, "原始请求", crate::TaskState::Completed);
    let session = snapshot.sessions.get_mut(&1).unwrap();
    session.recovery.project.id = "test-project".into();
    magumu_context::synchronize(session).unwrap();
    let scope = HistoryScope {
        project: session.recovery.project.id.clone(),
        session: session.id,
    };
    let first = session.recovery.sources[0].clone();
    journal.append(&snapshot).unwrap();
    let old_view = journal.history().unwrap().latest(&scope).unwrap();

    // 旧进程已经持久化实体正文，但结束后未再准备模型请求，少了来源。
    let reply = "最后回复：中🙂 e\u{301}";
    snapshot
        .sessions
        .get_mut(&1)
        .unwrap()
        .messages
        .push(crate::Message::text("assistant", reply));
    snapshot.sequence += 1;
    journal.append(&snapshot).unwrap();
    drop(journal);

    let (journal, recovered) = Journal::open(&path).unwrap();
    let sources = &recovered.sessions[&1].recovery.sources;
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0], first);
    let history = journal.history().unwrap();
    let budget = PageBudget {
        items: 2,
        bytes: 4096,
    };
    let old = history.window(&old_view, None, true, budget).unwrap();
    assert_eq!(old.items.last().unwrap().source, first.reference);
    let current = history.latest(&scope).unwrap();
    let tail = history.window(&current, None, true, budget).unwrap();
    let source = &tail.items.last().unwrap().source;
    assert_eq!(source, &sources[1].reference);
    let body = history
        .read(&current, source.message, BodyField::Content, None, budget)
        .unwrap();
    assert_eq!(body.bytes, reply.as_bytes());
}

#[test]
fn memory_has_no_disk_resources() {
    let mut journal = Journal::memory();
    assert_eq!(journal.path(), None);
    assert!(journal.database.is_none());
    assert!(journal._lock.is_none());
    journal.append(&Snapshot::default()).unwrap();
}

#[test]
fn source_lock_is_exclusive_and_released_with_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    assert_eq!(journal.path(), Some(path.as_path()));
    assert!(matches!(Journal::open(&path), Err(crate::Error::Io(_))));
    drop(journal);
    assert!(Journal::open(&path).is_ok());
}

#[test]
fn failed_entity_commit_rolls_back_and_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let generation = Journal::durable_generation(&path).unwrap();
    journal
        .database
        .as_ref()
        .unwrap()
        .connection()
        .execute_batch(
            "CREATE TRIGGER reject_root BEFORE UPDATE ON entity_head
         BEGIN SELECT RAISE(ABORT,'injected checkpoint failure'); END;",
        )
        .unwrap();
    snapshot.sequence = 1;
    snapshot.notices.push("pending".into());
    assert!(matches!(
        journal.append(&snapshot),
        Err(crate::Error::Io(_))
    ));
    assert_eq!(Journal::durable_generation(&path).unwrap(), generation);
    assert!(Journal::read_latest(&path).unwrap().notices.is_empty());
    journal
        .database
        .as_ref()
        .unwrap()
        .connection()
        .execute_batch("DROP TRIGGER reject_root")
        .unwrap();
    journal.append(&snapshot).unwrap();
    assert_eq!(
        Journal::read_latest(&path).unwrap().notices,
        snapshot.notices
    );
}

#[test]
fn failed_cold_session_promotion_preserves_retention() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    add_task(&mut snapshot, "冷会话原文", crate::TaskState::Completed);
    journal.append(&snapshot).unwrap();
    journal.retained_sessions.insert(1);
    let generation = Journal::durable_generation(&path).unwrap();
    let set_trigger = |journal: &Journal, sql| {
        journal
            .database
            .as_ref()
            .unwrap()
            .connection()
            .execute_batch(sql)
            .unwrap();
    };
    set_trigger(
        &journal,
        "CREATE TRIGGER reject_promotion BEFORE UPDATE ON entity_head
         BEGIN SELECT RAISE(ABORT,'injected promotion failure'); END;",
    );

    snapshot.sequence += 1;
    assert!(matches!(
        journal.append(&snapshot),
        Err(crate::Error::Io(_))
    ));
    assert!(journal.retained_sessions.contains(&1));
    assert_eq!(Journal::durable_generation(&path).unwrap(), generation);
    set_trigger(&journal, "DROP TRIGGER reject_promotion");

    let cold = snapshot.sessions.remove(&1).unwrap();
    journal.append(&snapshot).unwrap();
    assert_eq!(journal.load_session(1).unwrap().messages, cold.messages);
    assert!(journal.retained_sessions.contains(&1));
    snapshot.sessions.insert(1, cold);
    snapshot.sequence += 1;
    journal.append(&snapshot).unwrap();
    assert!(journal.retained_sessions.is_empty());
}

#[test]
fn published_empty_or_incomplete_database_is_rejected_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let database = path.with_extension("sqlite");
    std::fs::write(&database, []).unwrap();
    assert!(matches!(Journal::open(&path), Err(crate::Error::Io(_))));
    assert_eq!(std::fs::metadata(&database).unwrap().len(), 0);
    std::fs::remove_file(&database).unwrap();
    let (entity, _) = EntityJournal::open(&database).unwrap();
    drop(entity);
    let before = std::fs::read(&database).unwrap();
    assert!(matches!(Journal::open(&path), Err(crate::Error::Io(_))));
    assert_eq!(std::fs::read(&database).unwrap(), before);
}

#[test]
fn failed_legacy_fixture_flush_is_reported() {
    struct FailsFlush;
    impl std::io::Write for FailsFlush {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("flush failed"))
        }
    }
    assert!(matches!(
        write_snapshot(FailsFlush, &Snapshot::default()),
        Err(crate::Error::Io(_)),
    ));
}
