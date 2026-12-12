//! 实体格式损坏必须在修复表结构或修改持久状态前显式失败。
use super::*;
use std::path::Path;

fn create_database(path: &Path) {
    let (journal, _) = EntityJournal::open(path).unwrap();
    drop(journal);
}

fn assert_corrupt(path: &Path) {
    let error = match EntityJournal::open(path) {
        Err(error) => error,
        Ok(_) => panic!("corrupt entity schema was accepted"),
    };
    match error {
        crate::Error::Io(message) => {
            assert!(message.contains("corruption"), "{message}");
        }
        error => panic!("expected Io corruption, got {error}"),
    }
}

#[test]
fn missing_entity_tables_are_rejected_without_recreation() {
    for table in ["entity_schema", "entity_head", "entities", "entity_chunks"] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing.sqlite");
        create_database(&path);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!("DROP TABLE {table}"))
            .unwrap();
        drop(connection);
        assert_corrupt(&path);
        let connection = Connection::open(&path).unwrap();
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1)",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists, "{table} was recreated");
    }
}

#[test]
fn missing_columns_and_primary_keys_are_corruption() {
    let replacements = [
        (
            "entity_schema",
            "CREATE TABLE entity_schema(
            singleton INTEGER, version INTEGER NOT NULL);
             INSERT INTO entity_schema VALUES(1,2)",
        ),
        (
            "entity_head",
            "CREATE TABLE entity_head(
            singleton INTEGER PRIMARY KEY, generation INTEGER NOT NULL,
            seq BLOB NOT NULL)",
        ),
        (
            "entities",
            "CREATE TABLE entities(
            namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
            fingerprint BLOB NOT NULL, bytes INTEGER NOT NULL)",
        ),
        (
            "entity_chunks",
            "CREATE TABLE entity_chunks(
            namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
            ordinal INTEGER NOT NULL,
            PRIMARY KEY(namespace,owner,k,ordinal)) WITHOUT ROWID",
        ),
        (
            "entity_chunks",
            "CREATE TABLE entity_chunks(
            namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
            ordinal INTEGER NOT NULL, body BLOB NOT NULL)",
        ),
    ];
    for (table, replacement) in replacements {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("columns.sqlite");
        create_database(&path);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!("DROP TABLE {table}; {replacement};",))
            .unwrap();
        drop(connection);
        assert_corrupt(&path);
    }
}

#[test]
fn column_collation_is_checked_even_with_binary_primary_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("collation.sqlite");
    create_database(&path);
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "DROP TABLE entities;
         CREATE TABLE entities(
           namespace TEXT COLLATE NOCASE NOT NULL,
           owner TEXT NOT NULL, k TEXT NOT NULL,
           fingerprint BLOB NOT NULL, bytes INTEGER NOT NULL,
           PRIMARY KEY(namespace COLLATE BINARY,owner,k)) WITHOUT ROWID;",
        )
        .unwrap();
    drop(connection);
    assert_corrupt(&path);
}

#[test]
fn index_collation_is_checked_independently() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    create_database(&path);
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "DROP TABLE entities;
         CREATE TABLE entities(
           namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
           fingerprint BLOB NOT NULL, bytes INTEGER NOT NULL,
           PRIMARY KEY(namespace COLLATE NOCASE,owner,k)) WITHOUT ROWID;",
        )
        .unwrap();
    drop(connection);
    assert_corrupt(&path);
}

#[test]
fn unknown_entity_version_preserves_data_head_pragmas_and_permissions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("future.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let snapshot = fixture("保留原文", 37);
    journal.append(&snapshot).unwrap();
    drop(journal);
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "UPDATE entity_schema SET version=999;
         PRAGMA journal_mode=DELETE;",
        )
        .unwrap();
    drop(connection);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let error = match EntityJournal::open(&path) {
        Err(error) => error,
        Ok(_) => panic!("unknown entity version was accepted"),
    };
    assert!(matches!(error, crate::Error::Io(ref message)
        if message.contains("unsupported entity root version 999")));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640,
        );
    }
    let connection = Connection::open(&path).unwrap();
    equivalent(&snapshot, &fields::restore(&connection).unwrap());
    let mode: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
}

#[test]
fn equivalent_schema_with_different_sql_whitespace_is_accepted() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("equivalent.sqlite");
    create_database(&path);
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "DROP TABLE entity_chunks;
         CREATE TABLE \"entity_chunks\" (
           namespace TEXT NOT NULL , owner TEXT NOT NULL , k TEXT NOT NULL ,
           ordinal INTEGER NOT NULL , body BLOB NOT NULL ,
           PRIMARY KEY ( namespace , owner , k , ordinal ) ,
           FOREIGN KEY ( namespace , owner , k )
             REFERENCES entities ( namespace , owner , k ) ON DELETE CASCADE
         ) WITHOUT ROWID;",
        )
        .unwrap();
    drop(connection);
    let (journal, _) = EntityJournal::open(&path).unwrap();
    for table in ["seen", "seen_keys"] {
        let exists: bool = journal
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name=?1)",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists);
    }
}

#[test]
fn entity_name_conflicts_prevent_initial_creation() {
    for sql in [
        "CREATE TABLE entity_orphan(value BLOB)",
        "CREATE VIEW entity_schema AS SELECT 1 AS singleton, 2 AS version",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("conflict.sqlite");
        let history = HistoryStore::open(&path, 4096, 4096, 4096).unwrap();
        history.connection.execute_batch(sql).unwrap();
        drop(history);
        assert_corrupt(&path);
        let connection = Connection::open(&path).unwrap();
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='entities')",
            [], |row| row.get(0),
        ).unwrap();
        assert!(!exists);
    }
}

#[test]
fn missing_or_changed_chunk_cascade_keeps_existing_root_untouched() {
    for constraint in [
        "",
        ", FOREIGN KEY(namespace,owner,k)
         REFERENCES entities(namespace,owner,k) ON DELETE NO ACTION",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("foreign-key.sqlite");
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let snapshot = fixture("保留分块与根", 91);
        journal.append(&snapshot).unwrap();
        let head = generation(&journal);
        drop(journal);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "PRAGMA foreign_keys=OFF;
             CREATE TEMP TABLE saved AS SELECT * FROM entity_chunks;
             DROP TABLE entity_chunks;
             CREATE TABLE entity_chunks(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               ordinal INTEGER NOT NULL, body BLOB NOT NULL,
               PRIMARY KEY(namespace,owner,k,ordinal){constraint}
             ) WITHOUT ROWID;
             INSERT INTO entity_chunks SELECT * FROM saved;",
            ))
            .unwrap();
        drop(connection);
        let before = std::fs::read(&path).unwrap();
        assert_corrupt(&path);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let connection = Connection::open(&path).unwrap();
        equivalent(&snapshot, &fields::restore(&connection).unwrap());
        let actual: u64 = connection
            .query_row("SELECT generation FROM entity_head", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(actual, head);
    }
}
