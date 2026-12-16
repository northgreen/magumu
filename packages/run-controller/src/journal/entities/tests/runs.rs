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
    assert!(matches!(journal.load_run(12), Err(Error::Io(_))));
    assert!(
        matches!(journal.load_run(99), Err(Error::Unknown(message)) if message == "Run 99")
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
