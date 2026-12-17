use super::*;
use crate::journal::{
    Journal, backend, entities::EntityJournal, register_appended_sources,
};
use crate::{Agent, ExecutionSubject, Message, Run, RunState};
use magumu_session_api::history::{BodyField, HistoryScope, PageBudget};
use proptest::prelude::*;
use rusqlite::Connection;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn selected_startup_skips_corrupt_cold_body_but_full_open_rejects_it(
        text in "[a-z中🙂]{1,64}",
    ) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.jsonl");
        let snapshot = persist_sessions(&path, &text);
        let database_path = backend::database_path(&path).unwrap();
        let db = Connection::open(&database_path).unwrap();
        corrupt_chunks(&db, "session.messages", "9");
        let directory = inventory(&Reader(&db), &snapshot).unwrap();
        prop_assert_eq!(directory.without_explicit_reference, 2);
        let candidate = crate::journal::entities::run_locator::first_session(
            &db, 12, |_| true,
        ).unwrap();
        prop_assert_eq!(candidate, Some(9));
        let next_candidate = crate::journal::entities::run_locator::first_session(
            &db, 12, |id| id != 9,
        ).unwrap();
        prop_assert_eq!(next_candidate, Some(10));
        prop_assert_eq!(directory.members.iter().map(|member| member.map_id)
            .collect::<Vec<_>>(), vec![10, 7, 8, 9]);
        let selected = BTreeSet::from([8, 10]);
        let (journal, restored, retained) =
            EntityJournal::open_for_selected_startup(&database_path, &selected)
                .unwrap();
        let loaded: BTreeSet<_> = restored.sessions.keys().copied().collect();
        prop_assert_eq!(&loaded, &selected);
        prop_assert_eq!(retained, BTreeSet::from([7, 9]));
        prop_assert_eq!(restored.agents[&1].session, 7);
        prop_assert_eq!(restored.run_sessions[&11], 8);
        prop_assert!(matches!(journal.load_session(9), Err(crate::Error::Io(_))));
        drop(journal);

        let hot_corrupt = EntityJournal::open_for_selected_startup(
            &database_path, &BTreeSet::from([9]),
        );
        prop_assert!(matches!(hot_corrupt, Err(crate::Error::Io(_))));
        prop_assert!(matches!(Journal::open(&path), Err(crate::Error::Io(_))));
        prop_assert!(matches!(Journal::read_latest(&path), Err(crate::Error::Io(_))));
        corrupt_chunks(&db, "sessions", "");
        let corrupt_inventory =
            EntityJournal::open_for_selected_startup(&database_path, &selected);
        prop_assert!(matches!(corrupt_inventory, Err(crate::Error::Io(_))));
    }

    #[test]
    fn retained_checkpoint_allows_one_cold_session_to_load_on_same_owner(
        text in "[a-z中🙂]{1,64}",
    ) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.jsonl");
        let seed = persist_sessions(&path, &text);
        let database_path = backend::database_path(&path).unwrap();
        let selected = BTreeSet::from([8]);
        let (mut journal, mut restored, mut retained) =
            EntityJournal::open_for_selected_startup(&database_path, &selected)
                .unwrap();
        prop_assert_eq!(&retained, &BTreeSet::from([7, 9, 10]));
        checkpoint_retaining(&mut journal, &mut restored, &retained);

        let cold = journal.load_session(9).unwrap();
        prop_assert_eq!(serde_json::to_value(&cold).unwrap(),
            serde_json::to_value(&seed.sessions[&9]).unwrap());
        prop_assert!(restored.sessions.insert(9, cold).is_none());
        prop_assert!(retained.remove(&9));
        checkpoint_retaining(&mut journal, &mut restored, &retained);
        drop(journal);

        let full = Journal::read_latest(&path).unwrap();
        prop_assert_eq!(full.sequence, restored.sequence);
        prop_assert_eq!(serde_json::to_value(full.sessions).unwrap(),
            serde_json::to_value(seed.sessions).unwrap());
    }

    #[test]
    fn startup_and_followup_checkpoint_preserve_unreferenced_archive(
        text in "[a-z中🙂]{1,64}",
    ) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.jsonl");
        let seed = persist_sessions(&path, &text);
        downgrade_locator(&path);
        let database_path = backend::database_path(&path).unwrap();
        let selected = EntityJournal::open_for_selected_startup(
            &database_path, &BTreeSet::from([8]),
        );
        prop_assert!(matches!(selected, Err(crate::Error::Io(message))
            if message.contains("selected startup requires a current entity schema")));
        let (mut journal, mut restored) = Journal::open(&path).unwrap();
        prop_assert_eq!(&restored.run_sessions, &seed.run_sessions);
        prop_assert_eq!(restored.run_sessions[&11], 8);
        prop_assert_eq!(journal.legacy_message_session(11).unwrap(), Some(7));
        prop_assert_eq!(journal.legacy_message_session(12).unwrap(), Some(9));
        prop_assert_eq!(journal.legacy_message_session(13).unwrap(), None);
        prop_assert_eq!(restored.sessions[&8].messages[0].content.as_str(), text.as_str());
        prop_assert!(!restored.run_sessions.contains_key(&12));
        prop_assert_eq!(restored.sessions[&9].messages[0].run, Some(12));
        restored.notices.push(text.clone());
        journal.append(&restored).unwrap();
        drop(journal);
        let (journal, restored) = Journal::open(&path).unwrap();
        prop_assert_eq!(journal.legacy_message_session(12).unwrap(), Some(9));
        prop_assert_eq!(restored.sessions[&10].messages[0].content.as_str(), text.as_str());
        prop_assert_eq!(archived_content(&journal, &restored.sessions[&10]),
            text.as_bytes());
    }
}

#[test]
fn referenced_startup_retains_other_sessions_across_checkpoint() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let expected = persist_sessions(&path, "confirmed source");

    let (mut journal, mut restored) = Journal::open_referenced(&path).unwrap();
    assert_eq!(
        restored.sessions.keys().copied().collect::<Vec<_>>(),
        vec![7, 8],
    );
    assert_eq!(journal.legacy_message_session(12).unwrap(), Some(9));
    assert_eq!(journal.retained_legacy_message_session(11).unwrap(), None);
    assert_eq!(
        journal.retained_legacy_message_session(12).unwrap(),
        Some(9)
    );
    assert_eq!(
        journal.load_session(9).unwrap().messages,
        expected.sessions[&9].messages,
    );
    restored.sequence += 1;
    journal.append(&restored).unwrap();
    drop(journal);

    let full = Journal::read_latest(&path).unwrap();
    assert_eq!(full.sequence, restored.sequence);
    assert_eq!(
        serde_json::to_value(&full.sessions).unwrap(),
        serde_json::to_value(&expected.sessions).unwrap(),
    );
}

#[test]
fn selected_startup_rejects_an_unknown_session() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let seed = persist_sessions(&path, "confirmed source");
    let database_path = backend::database_path(&path).unwrap();
    let missing = seed.next_id;
    let result = EntityJournal::open_for_selected_startup(
        &database_path,
        &BTreeSet::from([7, missing]),
    );
    assert!(matches!(result, Err(crate::Error::Unknown(message))
        if message == format!("启动会话 {missing}")));
    let recovered = Journal::read_latest(&path).unwrap();
    assert_eq!(recovered.sequence, seed.sequence);
    assert_eq!(recovered.sessions.len(), seed.sessions.len());
}

#[test]
fn incremental_locator_keeps_prefixes_and_indexes_new_tails() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    persist_sessions(&path, "original");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let bases = crate::btw_persistence::message_heads(&snapshot, None);
    let mut message = Message::text("user", "new tail");
    message.run = Some(u64::MAX);
    snapshot
        .sessions
        .get_mut(&10)
        .unwrap()
        .messages
        .push(message);
    register_appended_sources(&mut snapshot).unwrap();
    let tail =
        crate::btw_persistence::persistent_tail(&mut snapshot, &bases).unwrap();
    journal.append_incremental(&tail, &bases).unwrap();
    drop(journal);

    let (journal, restored) = Journal::open(&path).unwrap();
    assert_eq!(journal.legacy_message_session(12).unwrap(), Some(9));
    assert_eq!(journal.legacy_message_session(u64::MAX).unwrap(), Some(10));
    assert_eq!(restored.sessions[&10].messages[0].content, "original");
    assert_eq!(restored.sessions[&10].messages[1].content, "new tail");
}

fn checkpoint_retaining(
    journal: &mut EntityJournal,
    snapshot: &mut Snapshot,
    retained: &BTreeSet<Id>,
) {
    use crate::btw_persistence::{message_heads, persistent_tail};

    snapshot.sequence += 1;
    let bases = message_heads(snapshot, None);
    let tail = persistent_tail(snapshot, &bases).unwrap();
    journal
        .commit_incremental_retaining(&tail, &bases, retained)
        .unwrap();
}

fn downgrade_locator(path: &std::path::Path) {
    let db = Connection::open(backend::database_path(path).unwrap()).unwrap();
    db.execute_batch(
        "DROP TABLE entity_message_runs;
         UPDATE entity_schema SET version=3 WHERE singleton=1;",
    )
    .unwrap();
}

fn persist_sessions(path: &std::path::Path, text: &str) -> Snapshot {
    let (mut journal, mut snapshot) = Journal::open(path).unwrap();
    snapshot.next_id = 20;
    snapshot.agents.insert(1, disabled_agent());
    snapshot.runs.insert(11, completed_run(11));
    snapshot.runs.insert(12, completed_run(12));
    snapshot.run_sessions.insert(11, 8);
    for id in 7..=10 {
        let mut message = Message::text("user", text);
        message.run = match id {
            7 | 8 => Some(11),
            9 | 10 => Some(12),
            _ => None,
        };
        let mut session = Session {
            id,
            context_tokens: 0,
            context_revision: 0,
            recovery: Default::default(),
            messages: vec![message],
            summaries: vec![],
        };
        session.recovery.project.id = if id == 9 {
            "another-project"
        } else {
            "startup-inventory"
        }
        .into();
        snapshot.sessions.insert(id, session);
    }
    register_appended_sources(&mut snapshot).unwrap();
    journal.append(&snapshot).unwrap();
    snapshot
}

fn completed_run(id: Id) -> Run {
    Run {
        id,
        agent: 1,
        task: 13,
        subject: ExecutionSubject::Task(13),
        lease: 1,
        state: RunState::Completed,
        prompt: String::new(),
        tools: vec![],
        text: String::new(),
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    }
}

fn disabled_agent() -> Agent {
    Agent {
        backend: None,
        id: 1,
        name: "disabled".into(),
        role: "worker".into(),
        model: "local".into(),
        workspace: "/tmp/startup-inventory".into(),
        session: 7,
        current: None,
        queue: vec![],
        revision: 0,
        enabled: false,
    }
}

fn corrupt_chunks(db: &Connection, namespace: &str, owner: &str) {
    let updated = db.execute(
        "UPDATE entity_chunks SET body=x'ff' WHERE namespace=?1 AND owner=?2",
        [namespace, owner],
    ).unwrap();
    assert!(updated > 0);
}

fn archived_content(journal: &Journal, session: &Session) -> Vec<u8> {
    let history = journal.history().unwrap();
    let token = history
        .latest(&HistoryScope {
            project: session.recovery.project.id.clone(),
            session: session.id,
        })
        .unwrap();
    history
        .read(
            &token,
            session.recovery.sources[0].reference.message,
            BodyField::Content,
            None,
            PageBudget {
                items: 2,
                bytes: 4096,
            },
        )
        .unwrap()
        .bytes
}

#[test]
fn referenced_startup_backfills_unarchived_sessions_once() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let database_path = backend::database_path(&path).unwrap();
    let seed = persist_sessions(&path, "legacy body");
    // An older migration could publish entities before the source archive.
    let db = Connection::open(&database_path).unwrap();
    let session_key = 9u64.to_be_bytes();
    db.execute("DELETE FROM chunks WHERE session=?1", [session_key])
        .unwrap();
    db.execute("DELETE FROM messages WHERE session=?1", [session_key])
        .unwrap();
    db.execute("DELETE FROM commits WHERE session=?1", [session_key])
        .unwrap();
    drop(db);

    let (journal, restored) = Journal::open_referenced(&path).unwrap();
    assert!(restored.sessions.contains_key(&9));
    assert!(!restored.sessions.contains_key(&10));
    assert_eq!(
        archived_content(&journal, &seed.sessions[&9]),
        b"legacy body"
    );
    drop(journal);

    let (journal, restored) = Journal::open_referenced(&path).unwrap();
    assert!(!restored.sessions.contains_key(&9));
    assert!(journal.retained_sessions().contains(&9));
    assert_eq!(
        archived_content(&journal, &seed.sessions[&9]),
        b"legacy body"
    );
}

#[test]
fn referenced_startup_rejects_archive_gap_even_with_matching_last_ordinal() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.jsonl");
    let mut seed = persist_sessions(&path, "first source");
    let (mut journal, _) = Journal::open(&path).unwrap();
    let cold = seed.sessions.get_mut(&9).unwrap();
    cold.messages
        .push(Message::text("assistant", "second source"));
    register_appended_sources(&mut seed).unwrap();
    let cold = seed.sessions.get_mut(&9).unwrap();
    let deleted = cold.recovery.sources[1].reference.message;
    cold.recovery.deleted_sources.push(deleted);
    journal.append(&seed).unwrap();
    drop(journal);

    let scope = HistoryScope {
        project: "another-project".into(),
        session: 9,
    };
    let (journal, restored) = Journal::open_referenced(&path).unwrap();
    assert!(!restored.sessions.contains_key(&9));
    let history = journal.history().unwrap();
    let view = history.latest(&scope).unwrap();
    assert!(matches!(
        history.version(&view, deleted),
        Err(magumu_session_api::history::HistoryError::SourceDeleted)
    ));
    drop(journal);

    let db = Connection::open(backend::database_path(&path).unwrap()).unwrap();
    let first = seed.sessions[&9].recovery.sources[0].reference.message;
    let keys = rusqlite::params![
        scope.project,
        9u64.to_be_bytes(),
        first.to_be_bytes()
    ];
    db.execute(
        "DELETE FROM chunks WHERE project=?1 AND session=?2 AND message=?3",
        keys,
    )
    .unwrap();
    let removed = db.execute(
        "DELETE FROM messages WHERE project=?1 AND session=?2 AND message=?3",
        keys,
    ).unwrap();
    assert_eq!(removed, 1);
    let last: Vec<u8> = db
        .query_row(
            "SELECT max(ordinal) FROM messages WHERE project=?1 AND session=?2",
            rusqlite::params![scope.project, 9u64.to_be_bytes()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(last, 1u64.to_be_bytes());
    drop(db);

    for result in [Journal::open_referenced(&path), Journal::open(&path)] {
        assert!(matches!(result, Err(crate::Error::Io(message))
            if message.contains("non-contiguous archive ordinals for session 9")
                && message.contains("another-project")));
    }
}

mod repair;
