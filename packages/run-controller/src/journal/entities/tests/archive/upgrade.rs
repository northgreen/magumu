//! The activity index must not change existing history or durable roots.
use super::*;
use magumu_session_api::entity_query::{ActiveKind, EntityKey};

fn make_legacy(journal: &EntityJournal) {
    journal
        .connection()
        .execute_batch(
            "DROP TABLE entity_active;
             DROP TABLE entity_message_runs;
             UPDATE entity_schema SET version=2 WHERE singleton=1;",
        )
        .unwrap();
}

fn assert_legacy(connection: &Connection) {
    let (version, objects): (u64, u64) = connection
        .query_row(
            "SELECT version,(SELECT count(*) FROM sqlite_schema
             WHERE name IN ('entity_active','entity_active_address',
                            'entity_message_runs','entity_message_runs_lookup'))
             FROM entity_schema WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((version, objects), (2, 0));
}

#[test]
fn legacy_activity_upgrade_preserves_existing_views() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    let text = "旧库原文\ne\u{301}🙂";
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let mut snapshot = state(text);
    let mut run = fixture("历史运行", 1).runs.remove(&11).unwrap();
    run.id = 11;
    run.state = crate::RunState::Generating;
    snapshot.runs.insert(run.id, run);
    journal.commit(&snapshot).unwrap();
    let before = journal.entity_view().unwrap();
    let scope = HistoryScope {
        project: "isolated".into(),
        session: 7,
    };
    let view = journal.history().latest(&scope).unwrap();
    let source = snapshot.sessions[&7].recovery.sources[0].reference.message;
    snapshot.sequence += 1;
    snapshot.runs.get_mut(&11).unwrap().text = "最新运行".into();
    journal.commit(&snapshot).unwrap();
    let head = journal.entity_view().unwrap();
    make_legacy(&journal);
    drop(journal);

    // A read-only probe must not upgrade the database.
    equivalent(&snapshot, &EntityJournal::read_snapshot(&path).unwrap());
    assert_legacy(&Connection::open(&path).unwrap());

    let (journal, restored) = EntityJournal::open(&path).unwrap();
    equivalent(&snapshot, &restored);
    assert_eq!(journal.entity_view().unwrap(), head);
    assert_eq!(journal.history().latest(&scope).unwrap(), view);
    let budget = PageBudget {
        items: 2,
        bytes: 4096,
    };
    let body = journal
        .history()
        .read(&view, source, BodyField::Content, None, budget)
        .unwrap();
    assert_eq!(body.bytes, text.as_bytes());
    let key = EntityKey {
        namespace: "run".into(),
        owner: "11".into(),
        key: "text".into(),
    };
    let old_run = journal.entity_read(&before, &key, None, budget).unwrap();
    assert_eq!(old_run.bytes, serde_json::to_vec("历史运行").unwrap());
    let active = journal
        .active(&head, ActiveKind::Run, None, budget)
        .unwrap();
    assert_eq!(active.items.len(), 1);
    assert_eq!(active.items[0].key.owner, "11");
    assert_eq!(active.items[0].state.as_deref(), Some("Generating"));
}

#[test]
fn legacy_activity_upgrade_rolls_back_index_and_version_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let snapshot = state("保留旧库原文");
    journal.commit(&snapshot).unwrap();
    let head = journal.entity_view().unwrap();
    make_legacy(&journal);
    journal
        .connection()
        .execute_batch(
            "CREATE TRIGGER reject_upgrade BEFORE UPDATE ON entity_schema
             BEGIN SELECT RAISE(ABORT,'test: reject version update'); END;",
        )
        .unwrap();
    drop(journal);

    let error = EntityJournal::open(&path).err().unwrap();
    assert!(error.to_string().contains("test: reject version update"));
    let connection = Connection::open(&path).unwrap();
    assert_legacy(&connection);
    equivalent(&snapshot, &EntityJournal::read_snapshot(&path).unwrap());
    connection
        .execute_batch("DROP TRIGGER reject_upgrade")
        .unwrap();
    drop(connection);
    let (journal, restored) = EntityJournal::open(&path).unwrap();
    equivalent(&snapshot, &restored);
    assert_eq!(journal.entity_view().unwrap(), head);
}
