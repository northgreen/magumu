//! 临时数据库中的版本查询属性及故障回归。
use super::*;
use crate::Snapshot;
use proptest::prelude::*;

fn limit(items: usize, bytes: usize) -> PageBudget {
    PageBudget { items, bytes }
}
fn notice(index: usize) -> EntityKey {
    EntityKey {
        namespace: "notices".into(),
        owner: String::new(),
        key: format!("{index:020}"),
    }
}
fn snapshot(notices: Vec<String>, sequence: u64) -> Snapshot {
    Snapshot {
        notices,
        sequence,
        ..Snapshot::default()
    }
}
fn body(
    journal: &EntityJournal,
    view: &EntityView,
    key: &EntityKey,
) -> Vec<u8> {
    let mut cursor = None;
    let mut bytes = Vec::new();
    loop {
        let page = journal
            .entity_read(view, key, cursor.as_ref(), limit(2, 19))
            .unwrap();
        assert!(page.bytes.len() <= 19);
        bytes.extend(page.bytes);
        cursor = page.next;
        if cursor.is_none() {
            return bytes;
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn frozen_versions_survive_upsert_delete_reorder_and_reopen(
        text in "[a-z中🙂]{1,90}", count in 3usize..18,
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("versions.sqlite");
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let original = snapshot(
            (0..count).map(|i| format!("{text}-{i}")).collect(), 1,
        );
        journal.append(&original).unwrap();
        let old = journal.entity_view().unwrap();
        journal.append(&original).unwrap();
        prop_assert_eq!(journal.entity_view().unwrap(), old.clone());
        let mut next = original.clone();
        next.notices.rotate_left(1);
        next.notices.pop();
        next.sequence = 2;
        journal.append(&next).unwrap();
        let current = journal.entity_view().unwrap();
        prop_assert_eq!(body(&journal, &old, &notice(count - 1)),
            serde_json::to_vec(&original.notices[count - 1]).unwrap());
        prop_assert!(matches!(journal.entity_read(
            &current, &notice(count - 1), None, limit(1, 10),
        ), Err(HistoryError::SourceDeleted)));
        let mut cursor = None;
        let mut keys = Vec::new();
        loop {
            let page = journal.entity_directory(
                &old, "notices", "", cursor.as_ref(), limit(2, 1024),
            ).unwrap();
            prop_assert!(page.items.len() <= 2 && page.bytes <= 1024);
            prop_assert_eq!(page.bytes, page.items.iter().map(|v|
                serde_json::to_vec(v).unwrap().len()).sum::<usize>());
            keys.extend(page.items.into_iter().map(|v| v.key.key));
            cursor = page.next;
            if cursor.is_none() { break; }
        }
        prop_assert_eq!(keys,
            (0..count).map(|i| notice(i).key).collect::<Vec<_>>());
        let mut cursor = None;
        let mut actual = Vec::new();
        loop {
            let page = journal.entity_changes(
                &current, old.generation, cursor.as_ref(), limit(2, 1024),
            ).unwrap();
            prop_assert!(page.items.len() <= 2 && page.bytes <= 1024);
            actual.extend(page.items.into_iter().map(|v| (
                v.generation, v.metadata.key.namespace,
                v.metadata.key.owner, v.metadata.key.key, v.deleted,
            )));
            cursor = page.next;
            if cursor.is_none() { break; }
        }
        let expected = {
            let mut statement = journal.connection().prepare(
                "SELECT generation,namespace,owner,k,deleted
                 FROM entity_versions WHERE generation>?1
                 ORDER BY generation,namespace,owner,k",
            ).unwrap();
            statement.query_map([old.generation], |row| Ok((
                row.get::<_, u64>(0)?, row.get::<_, String>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
            ))).unwrap().collect::<Result<Vec<_>, _>>().unwrap()
        };
        prop_assert_eq!(actual, expected);
        drop(journal);
        let (journal, _) = EntityJournal::open(&path).unwrap();
        prop_assert_eq!(journal.entity_view().unwrap(), current);
        prop_assert_eq!(body(&journal, &old, &notice(0)),
            serde_json::to_vec(&original.notices[0]).unwrap());
    }
}

#[test]
fn cursors_reject_forged_positions_cross_space_view_and_database() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("first.sqlite")).unwrap();
    let data = snapshot(vec!["first".repeat(20), "second".into()], 1);
    journal.append(&data).unwrap();
    let view = journal.entity_view().unwrap();
    let page = journal
        .entity_directory(&view, "notices", "", None, limit(1, 1024))
        .unwrap();
    let mut directory = page.next.unwrap();
    assert!(matches!(
        journal.entity_directory(
            &view,
            "notices",
            "other",
            Some(&directory),
            limit(1, 1024),
        ),
        Err(HistoryError::InvalidCursor)
    ));
    directory.last_key.push('x');
    assert!(matches!(
        journal.entity_directory(
            &view,
            "notices",
            "",
            Some(&directory),
            limit(1, 1024),
        ),
        Err(HistoryError::InvalidCursor)
    ));
    let mut cursor = journal
        .entity_read(&view, &notice(0), None, limit(1, 5))
        .unwrap()
        .next
        .unwrap();
    cursor.byte_offset += 1;
    assert!(matches!(
        journal.entity_read(&view, &notice(0), Some(&cursor), limit(1, 5),),
        Err(HistoryError::InvalidCursor)
    ));
    let mut change = journal
        .entity_changes(&view, 0, None, limit(1, 1024))
        .unwrap()
        .next
        .unwrap();
    change.last_generation += 1;
    assert!(matches!(
        journal.entity_changes(&view, 0, Some(&change), limit(1, 1024),),
        Err(HistoryError::InvalidCursor)
    ));
    journal
        .append(&snapshot(vec!["updated".into()], 2))
        .unwrap();
    let current = journal.entity_view().unwrap();
    assert!(matches!(
        journal.entity_read(&current, &notice(0), Some(&cursor), limit(1, 5),),
        Err(HistoryError::InvalidCursor)
    ));
    let (mut other, _) =
        EntityJournal::open(&temporary.path().join("second.sqlite")).unwrap();
    other.append(&data).unwrap();
    assert!(matches!(
        other.entity_directory(&view, "notices", "", None, limit(1, 1024),),
        Err(HistoryError::InvalidCursor)
    ));
}

#[test]
fn oversized_key_and_tiny_body_pages_stay_bounded() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("budget.sqlite")).unwrap();
    let text = "中🙂".repeat(10000);
    journal.append(&snapshot(vec![text.clone()], 1)).unwrap();
    let view = journal.entity_view().unwrap();
    assert_eq!(
        body(&journal, &view, &notice(0)),
        serde_json::to_vec(&text).unwrap()
    );
    assert!(matches!(
        journal.entity_read(&view, &notice(0), None, limit(0, 5),),
        Err(HistoryError::InvalidBudget)
    ));
    assert!(matches!(
        journal.entity_directory(&view, "notices", "", None, limit(1, 1),),
        Err(HistoryError::BudgetExceeded)
    ));
    let transaction = journal.connection_mut().transaction().unwrap();
    let mut writer = super::super::store::Writer::new(&transaction).unwrap();
    writer.put("huge", "", &"k".repeat(200000), &text).unwrap();
    writer.finish(2, 0).unwrap();
    transaction.commit().unwrap();
    let view = journal.entity_view().unwrap();
    assert!(matches!(
        journal.entity_directory(&view, "huge", "", None, limit(1, 512),),
        Err(HistoryError::BudgetExceeded)
    ));
    assert!(matches!(
        journal.entity_changes(&view, 1, None, limit(1, 512),),
        Err(HistoryError::BudgetExceeded)
    ));
}

#[test]
fn version_insert_failure_rolls_back_body_head_and_root() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("rollback.sqlite")).unwrap();
    journal.append(&snapshot(vec!["before".into()], 1)).unwrap();
    let view = journal.entity_view().unwrap();
    journal
        .connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_version
         BEFORE INSERT ON main.entity_version_chunks
         BEGIN SELECT RAISE(ABORT,'injected version failure'); END;",
        )
        .unwrap();
    assert!(journal.append(&snapshot(vec!["after".into()], 2)).is_err());
    assert_eq!(journal.entity_view().unwrap(), view);
    assert_eq!(journal.restore().unwrap().notices, vec!["before"]);
    assert_eq!(body(&journal, &view, &notice(0)), b"\"before\"");
    let roots: u64 = journal
        .connection()
        .query_row("SELECT count(*) FROM root_versions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(roots, 1);
}

#[test]
fn publication_cleanup_removes_transient_version_bodies() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("clean.sqlite")).unwrap();
    journal
        .append(&snapshot(vec!["BTW secret".into()], 1))
        .unwrap();
    let old = journal.entity_view().unwrap();
    journal
        .append(&snapshot(vec!["persistent".into()], 2))
        .unwrap();
    let current = journal.entity_view().unwrap();
    journal.clean_versions().unwrap();
    assert_eq!(journal.entity_view().unwrap(), current);
    assert!(matches!(
        journal.entity_read(&old, &notice(0), None, limit(1, 1024),),
        Err(HistoryError::NotDurable)
    ));
    let secrets: u64 = journal
        .connection()
        .query_row(
            "SELECT count(*) FROM entity_version_chunks
         WHERE instr(body,CAST('BTW secret' AS BLOB))>0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(secrets, 0);
    let roots: u64 = journal
        .connection()
        .query_row("SELECT count(*) FROM root_versions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(roots, 1);
}

#[test]
fn later_appends_do_not_extend_change_cursor_upper_bound() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("upper.sqlite")).unwrap();
    journal.append(&snapshot(vec!["first".into()], 1)).unwrap();
    let view = journal.entity_view().unwrap();
    let first = journal
        .entity_changes(&view, 0, None, limit(1, 1024))
        .unwrap();
    let mut cursor = first.next;
    let mut items = first.items;
    journal.append(&snapshot(vec!["later".into()], 2)).unwrap();
    while let Some(position) = cursor {
        let page = journal
            .entity_changes(&view, 0, Some(&position), limit(1, 1024))
            .unwrap();
        items.extend(page.items);
        cursor = page.next;
    }
    assert!(items.iter().all(|v| v.generation == view.generation));
    let expected: usize = journal
        .connection()
        .query_row(
            "SELECT count(*) FROM entity_versions WHERE generation<=?1",
            [view.generation],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(items.len(), expected);
}

#[test]
fn exhausted_generation_fails_and_preserves_current_entities() {
    let temporary = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&temporary.path().join("overflow.sqlite")).unwrap();
    journal.append(&snapshot(vec!["before".into()], 1)).unwrap();
    journal
        .connection()
        .execute("UPDATE entity_head SET generation=?1", [i64::MAX])
        .unwrap();
    let error = journal
        .append(&snapshot(vec!["after".into()], 2))
        .unwrap_err();
    assert!(matches!(error, crate::Error::Io(message)
        if message.contains("entity generation exhausted")));
    let value: String = super::super::store::Reader(journal.connection())
        .value("notices", "", "00000000000000000000")
        .unwrap();
    assert_eq!(value, "before");
}

#[test]
fn reopen_checks_version_tables_and_change_index_collation() {
    for alteration in [
        "DROP TABLE entity_version_chunks",
        "DROP TABLE entity_versions",
        "DROP TABLE root_versions",
        "DROP INDEX entity_changes;
         CREATE INDEX entity_changes ON entity_versions(
           generation,namespace COLLATE NOCASE,owner,k)",
    ] {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("schema.sqlite");
        let (journal, _) = EntityJournal::open(&path).unwrap();
        journal.connection().execute_batch(alteration).unwrap();
        drop(journal);
        assert!(EntityJournal::open(&path).is_err());
    }
}
