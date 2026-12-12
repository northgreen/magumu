//! 同连接实体附加表与私有文件权限。
use super::super::history::{HistoryStore, schema::validate_tables};
use super::io;
use crate::Result;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

const TABLES: &[&str] = &[
    "entity_schema",
    "entity_head",
    "entities",
    "entity_chunks",
    "root_versions",
    "entity_versions",
    "entity_version_chunks",
];

pub(super) fn open(path: &Path) -> Result<HistoryStore> {
    if path.as_os_str().is_empty()
        || path.to_str().is_some_and(|p| p.starts_with("file:"))
        || path == Path::new(":memory:")
    {
        return Err(io("expected a concrete checkpoint path"));
    }
    preflight(path)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    drop(file);
    let history =
        HistoryStore::open(path, 64 * 1024, 16 * 1024, 4096).map_err(io)?;
    #[cfg(unix)]
    private_sidecars(path)?;
    initialize(&history.connection)?;
    Ok(history)
}

fn preflight(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    }
    // 在修改权限和持久化 pragma 前，以一致的只读快照检查实体格式。
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io)?;
    let transaction = connection.unchecked_transaction().map_err(io)?;
    existing_schema(&transaction)?;
    transaction.commit().map_err(io)
}

#[cfg(unix)]
fn private_sidecars(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        match std::fs::set_permissions(
            std::path::PathBuf::from(sidecar),
            std::fs::Permissions::from_mode(0o600),
        ) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn corruption(error: impl std::fmt::Display) -> crate::Error {
    io(format!("entity schema corruption: {error}"))
}

fn existing_schema(connection: &Connection) -> Result<bool> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE name='entity_schema' COLLATE NOCASE)",
            [],
            |row| row.get(0),
        )
        .map_err(corruption)?;
    if !exists {
        let conflicts: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
                 WHERE lower(name) GLOB 'entity_*'
                    OR lower(name) IN ('entities','root_versions'))",
                [],
                |row| row.get(0),
            )
            .map_err(corruption)?;
        if conflicts {
            return Err(corruption("entity names exist without entity_schema"));
        }
        return Ok(false);
    }
    // user_version 由 history 管理；实体表保留独立的根格式版本。
    let version: i64 = connection
        .query_row(
            "SELECT version FROM entity_schema WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(corruption)?;
    if version != 2 {
        return Err(io(format!("unsupported entity root version {version}")));
    }
    let expected = Connection::open_in_memory().map_err(io)?;
    create(&expected)?;
    validate_tables(connection, &expected, TABLES).map_err(corruption)?;
    if change_index(connection)? != change_index(&expected)? {
        return Err(corruption("invalid entity change index"));
    }
    Ok(true)
}

fn change_index(
    connection: &Connection,
) -> Result<Vec<(String, bool, String)>> {
    let mut statement = connection
        .prepare(
            "SELECT coalesce(x.name,''),x.desc,upper(coalesce(x.coll,''))
         FROM pragma_index_list('entity_versions') i,
           pragma_index_xinfo(i.name) x
         WHERE i.name='entity_changes' AND i.partial=0 AND x.key=1
         ORDER BY x.seqno LIMIT 8",
        )
        .map_err(corruption)?;
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(corruption)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(corruption)
}

fn initialize(connection: &Connection) -> Result<()> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    if !existing_schema(&transaction)? {
        create(&transaction)?;
    }
    transaction.commit().map_err(io)?;
    connection
        .execute_batch(
            "CREATE TEMP TABLE seen(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               PRIMARY KEY(namespace,owner,k)) WITHOUT ROWID;
             CREATE TEMP TABLE entity_dirty(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               PRIMARY KEY(namespace,owner,k)) WITHOUT ROWID;
             CREATE TEMP TABLE seen_keys(
               path TEXT NOT NULL, k TEXT NOT NULL,
               PRIMARY KEY(path,k)) WITHOUT ROWID;",
        )
        .map_err(io)
}

fn create(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TABLE entity_schema(
               singleton INTEGER PRIMARY KEY CHECK(singleton=1),
               version INTEGER NOT NULL);
             INSERT INTO entity_schema VALUES(1,2);
             CREATE TABLE entity_head(
               singleton INTEGER PRIMARY KEY CHECK(singleton=1),
               generation INTEGER NOT NULL, seq BLOB NOT NULL,
               next_id BLOB NOT NULL);
             CREATE TABLE entities(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               fingerprint BLOB NOT NULL, bytes INTEGER NOT NULL,
               PRIMARY KEY(namespace,owner,k)) WITHOUT ROWID;
             CREATE TABLE entity_chunks(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               ordinal INTEGER NOT NULL, body BLOB NOT NULL,
               PRIMARY KEY(namespace,owner,k,ordinal),
               FOREIGN KEY(namespace,owner,k)
                 REFERENCES entities(namespace,owner,k) ON DELETE CASCADE
             ) WITHOUT ROWID;
             CREATE TABLE root_versions(
               generation INTEGER PRIMARY KEY, seq BLOB NOT NULL,
               next_id BLOB NOT NULL);
             CREATE TABLE entity_versions(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               generation INTEGER NOT NULL, deleted INTEGER NOT NULL,
               fingerprint BLOB NOT NULL, bytes INTEGER NOT NULL,
               PRIMARY KEY(namespace,owner,k,generation),
               FOREIGN KEY(generation) REFERENCES root_versions(generation)
                 ON DELETE CASCADE) WITHOUT ROWID;
             CREATE INDEX entity_changes ON entity_versions(
               generation,namespace,owner,k);
             CREATE TABLE entity_version_chunks(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               generation INTEGER NOT NULL, ordinal INTEGER NOT NULL,
               body BLOB NOT NULL,
               PRIMARY KEY(namespace,owner,k,generation,ordinal),
               FOREIGN KEY(namespace,owner,k,generation)
                 REFERENCES entity_versions(namespace,owner,k,generation)
                 ON DELETE CASCADE) WITHOUT ROWID;",
        )
        .map_err(io)
}
