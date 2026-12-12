//! 只读核验、联合事务及迁移撤回的回归。
use super::*;

#[test]
fn import_none_and_duplicate_keys_preserve_the_previous_root() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("withdrawn.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let old = fixture("已有根", 9);
    journal.append(&old).unwrap();
    let head = generation(&journal);
    let committed = journal
        .import_record(|sink| {
            sink.unique("/", "sequence")?;
            sink.put("snapshot", "", "default_model", &Some("新模型"))?;
            Ok(None)
        })
        .unwrap();
    assert!(!committed);
    equivalent(&old, &journal.restore().unwrap());
    assert_eq!(generation(&journal), head);
    let error = journal
        .import_record(|sink| {
            sink.unique("/", "sequence")?;
            sink.unique("/session/7", "id")?;
            sink.unique("/session/8", "id")?;
            sink.unique("/", "sequence")?;
            Ok(Some((10, 100)))
        })
        .unwrap_err();
    assert!(matches!(error, crate::Error::Io(_)));
    equivalent(&old, &journal.restore().unwrap());
    assert_eq!(generation(&journal), head);
}

#[test]
fn readonly_probe_preserves_execution_and_detects_missing_scalar() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("readonly.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let snapshot = fixture("原文", 29);
    journal.append(&snapshot).unwrap();
    let head = generation(&journal);
    equivalent(&snapshot, &EntityJournal::read_snapshot(&path).unwrap());
    assert_eq!(generation(&journal), head);
    assert_eq!(
        journal
            .connection()
            .execute(
                "DELETE FROM entities WHERE namespace='run' AND owner='11'
         AND k='input_tokens'",
                [],
            )
            .unwrap(),
        1
    );
    assert!(matches!(
        EntityJournal::read_snapshot(&path),
        Err(crate::Error::Io(_))
    ));
    let missing = directory.path().join("missing.sqlite");
    assert!(matches!(
        EntityJournal::read_snapshot(&missing),
        Err(crate::Error::Io(_))
    ));
    assert!(!missing.exists());
}

#[test]
fn owner_transaction_commits_and_rolls_back_both_surfaces() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("joint.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let old = fixture("之前", 1);
    let next = fixture("之后", 2);
    journal.append(&old).unwrap();
    journal
        .connection()
        .execute("CREATE TABLE owner_probe(id INTEGER)", [])
        .unwrap();
    {
        let transaction = journal.connection_mut().transaction().unwrap();
        transaction
            .execute("INSERT INTO owner_probe VALUES(1)", [])
            .unwrap();
        EntityJournal::append_in(&transaction, &next).unwrap();
        // 丢弃 owner 事务同时撤回两类写入。
    }
    equivalent(&old, &EntityJournal::read_snapshot(&path).unwrap());
    let count: u64 = journal
        .connection()
        .query_row("SELECT count(*) FROM owner_probe", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    {
        let transaction = journal.connection_mut().transaction().unwrap();
        transaction
            .execute("INSERT INTO owner_probe VALUES(1)", [])
            .unwrap();
        EntityJournal::append_in(&transaction, &next).unwrap();
        transaction.commit().unwrap();
    }
    equivalent(&next, &EntityJournal::read_snapshot(&path).unwrap());
    let count: u64 = journal
        .connection()
        .query_row("SELECT count(*) FROM owner_probe", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}
