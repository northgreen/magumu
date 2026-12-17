use super::{EntityJournal, archive::archived_session, fixture};
use crate::{Error, Message, RunState, Snapshot};
use magumu_session_api::{
    entity_query::{EntityKey, EntityView},
    history::{HistoryError, HistoryScope, PageBudget},
};
use std::collections::{BTreeMap, BTreeSet};

fn seed(journal: &mut EntityJournal) {
    let mut runs = fixture("request payload", 1).runs;
    for (id, run) in &mut runs {
        run.id = *id;
    }
    runs.get_mut(&12).unwrap().state = RunState::Completed;
    journal
        .commit(&Snapshot {
            runs,
            sessions: BTreeMap::from([(7, archived_session(7, "prefix"))]),
            sequence: 1,
            ..Snapshot::default()
        })
        .unwrap();
}

fn request_key() -> EntityKey {
    EntityKey {
        namespace: "run.requests".into(),
        owner: "12".into(),
        key: format!("{:020}", 0),
    }
}

const BUDGET: PageBudget = PageBudget {
    items: 8,
    bytes: 4096,
};

fn request(journal: &EntityJournal, view: &EntityView) -> (u64, Vec<u8>) {
    let key = request_key();
    let directory = journal
        .entity_directory(view, &key.namespace, &key.owner, None, BUDGET)
        .unwrap();
    let metadata = directory.items.iter().find(|row| row.key == key).unwrap();
    let page = journal.entity_read(view, &key, None, BUDGET).unwrap();
    assert!(page.next.is_none());
    (metadata.version, page.bytes)
}

#[test]
fn selected_runs_keep_bytes_and_revision_across_full_and_tail_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    seed(&mut journal);
    drop(journal);

    let (mut journal, mut loaded, retained) =
        EntityJournal::open_for_selected_run_startup(
            &path,
            &BTreeSet::from([11]),
        )
        .unwrap();
    assert_eq!(loaded.runs.keys().copied().collect::<Vec<_>>(), [11]);
    assert_eq!(retained, BTreeSet::from([12]));
    let frozen = journal.entity_view().unwrap();
    let original = request(&journal, &frozen);
    let cold = journal.load_run(12).unwrap();
    assert_eq!(original.1, serde_json::to_vec(&cold.requests[0]).unwrap());

    let bases = BTreeMap::from([(7, 1)]);
    for incremental in [false, true] {
        loaded.sequence += 1;
        loaded.runs.get_mut(&11).unwrap().text.push('!');
        if incremental {
            // The previous checkpoint already persisted this prefix.
            loaded.sessions.get_mut(&7).unwrap().messages.clear();
        }
        journal
            .commit_retaining_entities(
                &loaded,
                incremental.then_some(&bases),
                &BTreeSet::new(),
                &retained,
            )
            .unwrap();
        let current = journal.entity_view().unwrap();
        assert_eq!(current.sequence, loaded.sequence);
        assert_eq!(request(&journal, &current), original);
        assert_eq!(request(&journal, &frozen), original);
    }

    loaded.sequence += 1;
    loaded.sessions.insert(7, archived_session(7, "prefix"));
    journal.commit(&loaded).unwrap();
    let current = journal.entity_view().unwrap();
    assert!(matches!(
        journal.entity_read(&current, &request_key(), None, BUDGET),
        Err(HistoryError::SourceDeleted)
    ));
    assert_eq!(request(&journal, &frozen), original);
}

#[test]
fn selected_startup_checks_membership_and_hot_runs_without_decoding_cold_body()
{
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selection.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    seed(&mut journal);
    let frozen = journal.entity_view().unwrap();
    journal.connection().execute_batch(
        "UPDATE entity_chunks SET body=x'00' WHERE namespace='run.requests' AND owner='12';
         INSERT INTO entity_active VALUES('pin','runs','','12','ancestor_run');",
    ).unwrap();
    drop(journal);

    let selected = BTreeSet::from([11]);
    assert!(
        matches!(EntityJournal::open_for_selected_run_startup(&path, &selected), Err(Error::Io(message)) if message.contains("pinned Run 12"))
    );
    let history = super::super::schema::open_current(&path).unwrap();
    history
        .connection
        .execute("DELETE FROM entity_active WHERE kind='pin'", [])
        .unwrap();
    drop(history);
    assert!(
        matches!(EntityJournal::open_for_selected_run_startup(&path, &BTreeSet::new()), Err(Error::Io(message)) if message.contains("Run 11 omitted"))
    );
    assert!(
        matches!(EntityJournal::open_for_selected_run_startup(&path, &BTreeSet::from([11, 99])), Err(Error::Unknown(message)) if message == "Run 99")
    );
    let (journal, _, retained) =
        EntityJournal::open_for_selected_run_startup(&path, &selected).unwrap();
    assert_eq!(retained, BTreeSet::from([12]));
    assert_eq!(journal.entity_view().unwrap(), frozen);
    assert_eq!(
        journal.load_run_metadata(12).unwrap(),
        crate::journal::RunMetadata {
            id: 12,
            agent: 1,
            task: 3,
        },
    );
    assert!(matches!(journal.load_run(12), Err(Error::Io(_))));
    assert!(
        matches!(journal.load_run(99), Err(Error::Unknown(message)) if message == "Run 99")
    );
    assert!(
        matches!(journal.load_run_metadata(99), Err(Error::Unknown(message)) if message == "Run 99")
    );
}

#[test]
fn invalid_retention_and_late_failure_preserve_confirmed_root() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    seed(&mut journal);
    drop(journal);
    let (mut journal, mut loaded, retained) =
        EntityJournal::open_for_selected_run_startup(
            &path,
            &BTreeSet::from([11]),
        )
        .unwrap();
    let frozen = journal.entity_view().unwrap();
    let original = request(&journal, &frozen);
    let sessions = BTreeSet::new();
    loaded.sequence += 1;
    loaded.runs.get_mut(&11).unwrap().text.push('!');
    for (ids, expected) in [
        (BTreeSet::from([12, 99]), "Run 99 is not durable"),
        (BTreeSet::from([11]), "Run 11 is both written and retained"),
    ] {
        assert!(
            matches!(journal.commit_retaining_entities(&loaded, None, &sessions, &ids), Err(Error::Io(message)) if message.contains(expected))
        );
        assert_eq!(journal.entity_view().unwrap(), frozen);
    }
    journal
        .connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_root BEFORE INSERT ON main.root_versions
         BEGIN SELECT RAISE(ABORT,'injected root failure'); END;",
        )
        .unwrap();
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 7,
    };
    let archived = journal.history().latest(&scope).unwrap();
    let mut tail = loaded.clone();
    let session = tail.sessions.get_mut(&7).unwrap();
    session.messages.push(Message::text("assistant", "pending"));
    magumu_context::synchronize(session).unwrap();
    session.messages.remove(0);
    let bases = BTreeMap::from([(7, 1)]);
    let failed = journal.commit_retaining_entities(
        &tail,
        Some(&bases),
        &sessions,
        &retained,
    );
    assert!(matches!(failed, Err(Error::Io(message))
        if message.contains("injected root failure")));
    assert_eq!(journal.history().latest(&scope).unwrap(), archived);
    assert_eq!(journal.entity_view().unwrap(), frozen);
    assert_eq!(request(&journal, &frozen), original);
    assert_eq!(journal.load_run(11).unwrap().text, "request payload");
    journal
        .connection()
        .execute_batch("DROP TRIGGER fail_root")
        .unwrap();
    journal
        .commit_retaining_entities(&loaded, None, &sessions, &retained)
        .unwrap();
    assert_eq!(request(&journal, &journal.entity_view().unwrap()), original);
}

fn seed_run_payloads(path: &std::path::Path) -> EntityView {
    let (mut journal, _) = EntityJournal::open(path).unwrap();
    seed(&mut journal);
    journal.entity_view().unwrap()
}

fn run_payload_bytes(
    journal: &EntityJournal,
    view: &EntityView,
    request_count: usize,
) -> Vec<Vec<u8>> {
    let prompt = EntityKey {
        namespace: "run".into(),
        owner: "12".into(),
        key: "prompt".into(),
    };
    let requests = (0..request_count).map(|ordinal| EntityKey {
        key: format!("{ordinal:020}"),
        ..request_key()
    });
    std::iter::once(prompt)
        .chain(requests)
        .map(|key| {
            let page = journal.entity_read(view, &key, None, BUDGET).unwrap();
            assert!(page.next.is_none());
            page.bytes
        })
        .collect()
}

fn assert_run_payloads_load(journal: &EntityJournal, run: &crate::Run) {
    assert_eq!(journal.load_run_prompt(run.id).unwrap(), run.prompt);
    for (ordinal, expected) in run.requests.iter().enumerate() {
        let actual = journal.load_run_request(run.id, ordinal).unwrap();
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            serde_json::to_vec(expected).unwrap(),
            "request {ordinal}"
        );
    }
    let ordinal = run.requests.len();
    let result = journal.load_run_request(run.id, ordinal);
    assert!(matches!(result, Err(Error::Unknown(message))
        if message == format!("Run {} request {ordinal}", run.id)));
}

#[test]
fn run_payloads_preserve_terminal_header_count_and_entity_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cold-payloads.sqlite");
    let frozen = seed_run_payloads(&path);
    let (mut journal, mut loaded, residency) =
        EntityJournal::open_with_cold_run_payloads(
            &path,
            &BTreeSet::from([12]),
        )
        .unwrap();
    let original = journal.load_run(12).unwrap();
    let count = original.requests.len();
    assert_eq!(count, 3);
    assert_eq!(residency.request_count(12), Some(count));
    assert_eq!(residency.request_count(11), None);
    assert_eq!(loaded.runs[&11].requests.len(), count);
    let mut header = original.clone();
    header.prompt.clear();
    header.requests.clear();
    assert_eq!(
        serde_json::to_vec(&loaded.runs[&12]).unwrap(),
        serde_json::to_vec(&header).unwrap()
    );
    assert_run_payloads_load(&journal, &original);
    let bytes = run_payload_bytes(&journal, &frozen, count);

    loaded.sequence += 1;
    loaded.runs.get_mut(&12).unwrap().text.push('!');
    journal
        .commit_retaining_run_payloads(&loaded, None, &residency)
        .unwrap();
    let committed = journal.entity_view().unwrap();
    assert_eq!(committed.sequence, loaded.sequence);
    assert_eq!(run_payload_bytes(&journal, &committed, count), bytes);
    assert_eq!(run_payload_bytes(&journal, &frozen, count), bytes);
    assert_run_payloads_load(&journal, &original);
    drop(journal);

    let (journal, restored) = EntityJournal::open(&path).unwrap();
    assert_eq!(journal.entity_view().unwrap(), committed);
    assert_eq!(run_payload_bytes(&journal, &committed, count), bytes);
    let mut expected = original;
    expected.text.push('!');
    assert_eq!(
        serde_json::to_vec(&restored.runs[&12]).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}

#[test]
fn run_payloads_reject_active_and_pinned_runs_without_advancing_root() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cold-ineligible.sqlite");
    let frozen = seed_run_payloads(&path);
    let active = EntityJournal::open_with_cold_run_payloads(
        &path,
        &BTreeSet::from([11]),
    );
    assert!(matches!(active, Err(Error::Io(message))
        if message.contains("Run 11 is active")));

    let cold = BTreeSet::from([12]);
    let (mut journal, mut loaded, residency) =
        EntityJournal::open_with_cold_run_payloads(&path, &cold).unwrap();
    assert_eq!(journal.entity_view().unwrap(), frozen);
    let original = journal.restore().unwrap();
    loaded.sequence += 1;
    loaded.runs.get_mut(&12).unwrap().state = RunState::Generating;
    let active =
        journal.commit_retaining_run_payloads(&loaded, None, &residency);
    assert!(matches!(active, Err(Error::Io(message))
        if message.contains("Run 12 is active")));
    assert_eq!(journal.entity_view().unwrap(), frozen);

    loaded.runs.get_mut(&12).unwrap().state = RunState::Completed;
    journal
        .connection()
        .execute_batch(
            "INSERT INTO entity_active
             VALUES('pin','runs','','12','ancestor_run');",
        )
        .unwrap();
    let pinned = EntityJournal::open_with_cold_run_payloads(&path, &cold);
    assert!(matches!(pinned, Err(Error::Io(message))
        if message.contains("Run 12 is pinned")));
    let pinned =
        journal.commit_retaining_run_payloads(&loaded, None, &residency);
    assert!(matches!(pinned, Err(Error::Io(message))
        if message.contains("Run 12 is pinned")));
    assert_eq!(journal.entity_view().unwrap(), frozen);
    drop(journal);

    let (journal, restored) = EntityJournal::open(&path).unwrap();
    assert_eq!(journal.entity_view().unwrap(), frozen);
    super::equivalent(&original, &restored);
}

#[test]
fn run_payloads_reject_prompt_and_request_overwrites_without_advancing_root() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cold-overwrite.sqlite");
    let frozen = seed_run_payloads(&path);
    let (mut journal, mut loaded, residency) =
        EntityJournal::open_with_cold_run_payloads(
            &path,
            &BTreeSet::from([12]),
        )
        .unwrap();
    let original = journal.restore().unwrap();
    let run = &original.runs[&12];
    let count = run.requests.len();
    let bytes = run_payload_bytes(&journal, &frozen, count);
    loaded.sequence += 1;
    loaded.runs.get_mut(&11).unwrap().text.push('!');

    for (prompt, requests) in [
        ("replacement prompt".into(), Vec::new()),
        (String::new(), vec![run.requests[1].clone()]),
    ] {
        let candidate = loaded.runs.get_mut(&12).unwrap();
        candidate.prompt = prompt;
        candidate.requests = requests;
        let result =
            journal.commit_retaining_run_payloads(&loaded, None, &residency);
        assert!(matches!(result, Err(Error::Io(message))
            if message.contains("Run 12 conflicts with retained payload")));
        assert_eq!(journal.entity_view().unwrap(), frozen);
        assert_eq!(run_payload_bytes(&journal, &frozen, count), bytes);
    }
    drop(journal);

    let (journal, restored) = EntityJournal::open(&path).unwrap();
    assert_eq!(journal.entity_view().unwrap(), frozen);
    assert_eq!(run_payload_bytes(&journal, &frozen, count), bytes);
    super::equivalent(&original, &restored);
}

#[test]
fn journal_append_preserves_cold_session_and_run_payloads_through_rollback() {
    use crate::journal::{Journal, backend};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("journal.jsonl");
    let (mut journal, _) = Journal::open(&path).unwrap();
    let mut runs = fixture("request payload", 1).runs;
    for (id, run) in &mut runs {
        run.id = *id;
        run.state = RunState::Completed;
    }
    let original = Snapshot {
        runs,
        sessions: BTreeMap::from([
            (7, archived_session(7, "confirmed prefix")),
            (8, archived_session(8, "cold source")),
        ]),
        sequence: 1,
        next_id: 20,
        ..Snapshot::default()
    };
    journal.append(&original).unwrap();
    drop(journal);

    let (mut journal, mut loaded) = Journal::open_with(&path, |path| {
        let (database, mut snapshot, payloads) =
            EntityJournal::open_with_cold_run_payloads(
                path,
                &BTreeSet::from([12]),
            )?;
        assert!(snapshot.sessions.remove(&8).is_some());
        Ok((database, snapshot, BTreeSet::from([8]), payloads))
    })
    .unwrap();
    assert_eq!(journal.retained_sessions(), &BTreeSet::from([8]));
    assert!(!loaded.sessions.contains_key(&8));
    assert!(loaded.runs[&12].prompt.is_empty());
    assert!(loaded.runs[&12].requests.is_empty());
    let run = &original.runs[&12];
    assert_eq!(
        journal.run_payloads.request_count(12),
        Some(run.requests.len())
    );

    loaded.sequence += 1;
    loaded.runs.get_mut(&12).unwrap().text.push('!');
    journal.append(&loaded).unwrap();
    loaded.sequence += 1;
    let session = loaded.sessions.get_mut(&7).unwrap();
    session
        .messages
        .push(Message::text("assistant", "committed tail"));
    magumu_context::synchronize(session).unwrap();
    let mut tail = loaded.clone();
    tail.sessions.get_mut(&7).unwrap().messages.remove(0);
    journal
        .append_incremental(&tail, &BTreeMap::from([(7, 1)]))
        .unwrap();

    let database = journal.database.as_ref().unwrap();
    let committed = database.entity_view().unwrap();
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 7,
    };
    let history = database.history().latest(&scope).unwrap();
    assert_run_payloads_load(database, run);
    database
        .connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_retaining_checkpoint
         BEFORE UPDATE ON main.entity_head
         WHEN (SELECT count(*) FROM main.messages)=4
         BEGIN SELECT RAISE(ABORT,'retaining checkpoint rollback'); END;",
        )
        .unwrap();

    let mut failed = loaded.clone();
    failed.sequence += 1;
    let session = failed.sessions.get_mut(&7).unwrap();
    session
        .messages
        .push(Message::text("assistant", "rolled back tail"));
    magumu_context::synchronize(session).unwrap();
    let pending = session.recovery.sources[2].reference.message;
    session.messages.drain(..2);
    let error = journal.append_incremental(&failed, &BTreeMap::from([(7, 2)]));
    assert!(matches!(error, Err(Error::Io(message))
        if message.contains("retaining checkpoint rollback")));
    assert_eq!(journal.retained_sessions(), &BTreeSet::from([8]));
    let database = journal.database.as_ref().unwrap();
    assert_eq!(database.entity_view().unwrap(), committed);
    assert_eq!(database.history().latest(&scope).unwrap(), history);
    assert_eq!(
        database.history().version(&history, pending),
        Err(HistoryError::MissingSource)
    );
    drop(journal);

    loaded.sessions.insert(8, original.sessions[&8].clone());
    let expected = loaded.runs.get_mut(&12).unwrap();
    expected.prompt.clone_from(&run.prompt);
    expected.requests.clone_from(&run.requests);
    let (database, reopened) =
        EntityJournal::open(&backend::database_path(&path).unwrap()).unwrap();
    assert_eq!(database.entity_view().unwrap(), committed);
    assert_eq!(database.history().latest(&scope).unwrap(), history);
    super::equivalent(&loaded, &reopened);
}
