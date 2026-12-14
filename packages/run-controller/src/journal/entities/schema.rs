//! 同连接实体附加表、版本迁移与私有文件权限。
mod legacy;

use super::super::history::{HistoryStore, schema::validate_tables};
use super::{fields, io};
use crate::{Result, Snapshot};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::Path;

const LEGACY_TABLES: &[&str] = &[
    "entity_schema",
    "entity_head",
    "entities",
    "entity_chunks",
    "root_versions",
    "entity_versions",
    "entity_version_chunks",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Legacy,
    Active,
}

pub(super) fn open(path: &Path) -> Result<(HistoryStore, Snapshot)> {
    if path.as_os_str().is_empty()
        || path.to_str().is_some_and(|p| p.starts_with("file:"))
        || path == Path::new(":memory:")
    {
        return Err(io("expected a concrete checkpoint path"));
    }
    let restored = match preflight(path)? {
        Some(Version::Legacy) => Some(upgrade(path)?),
        _ => None,
    };
    secure_file(path)?;
    let history =
        HistoryStore::open(path, 64 * 1024, 16 * 1024, 4096).map_err(io)?;
    #[cfg(unix)]
    private_sidecars(path)?;
    initialize(&history.connection)?;
    let snapshot = match restored {
        Some(snapshot) => snapshot,
        None => fields::restore(&history.connection)?,
    };
    Ok((history, snapshot))
}

fn secure_file(path: &Path) -> Result<()> {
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
    Ok(())
}

fn preflight(path: &Path) -> Result<Option<Version>> {
    match std::fs::metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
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
    let version = existing_schema(&transaction)?;
    transaction.commit().map_err(io)?;
    Ok(version)
}

fn upgrade(path: &Path) -> Result<Snapshot> {
    // 迁移前只设置当前连接的 pragma，保留旧库 journal_mode。
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io)?;
    connection
        .execute_batch(
            "PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
         PRAGMA mmap_size=0; PRAGMA cache_size=-4096; PRAGMA temp_store=FILE;",
        )
        .map_err(io)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io)?;
    validate_history_version(&transaction)?;
    super::super::history::schema::validate_schema(&transaction)
        .map_err(corruption)?;
    if existing_schema(&transaction)? != Some(Version::Legacy) {
        return Err(corruption("legacy schema changed during open"));
    }
    let snapshot = legacy::upgrade(&transaction)?;
    transaction.commit().map_err(io)?;
    Ok(snapshot)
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

pub(super) fn validate_readable(connection: &Connection) -> Result<()> {
    validate_history_version(connection)?;
    existing_schema(connection)?
        .map(|_| ())
        .ok_or_else(|| corruption("missing entity_schema"))
}

fn validate_history_version(connection: &Connection) -> Result<()> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(io)?;
    if !matches!(version, 1 | 2) {
        return Err(io(format!("unsupported history root version {version}")));
    }
    Ok(())
}

fn existing_schema(connection: &Connection) -> Result<Option<Version>> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE name='entity_schema' COLLATE NOCASE)",
            [],
            |row| row.get(0),
        )
        .map_err(corruption)?;
    if exists {
        let version = read_version(connection)?;
        validate_layout(connection, version)?;
        return Ok(Some(version));
    }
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
    Ok(None)
}

fn read_version(connection: &Connection) -> Result<Version> {
    // user_version 由 history 管理；实体表保留独立的根格式版本。
    let version: i64 = connection
        .query_row(
            "SELECT version FROM entity_schema WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(corruption)?;
    match version {
        2 => Ok(Version::Legacy),
        3 => Ok(Version::Active),
        _ => Err(io(format!("unsupported entity root version {version}"))),
    }
}

fn validate_layout(connection: &Connection, version: Version) -> Result<()> {
    let expected = Connection::open_in_memory().map_err(io)?;
    create_base(&expected)?;
    validate_tables(connection, &expected, LEGACY_TABLES)
        .map_err(corruption)?;
    if index(connection, "entity_versions", "entity_changes")?
        != index(&expected, "entity_versions", "entity_changes")?
    {
        return Err(corruption("invalid entity change index"));
    }
    match version {
        Version::Legacy => validate_legacy_layout(connection),
        Version::Active => validate_active_layout(connection, &expected),
    }
}

fn validate_legacy_layout(connection: &Connection) -> Result<()> {
    let unexpected: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE lower(name)
         IN ('entity_active','entity_active_address'))",
            [],
            |row| row.get(0),
        )
        .map_err(corruption)?;
    if unexpected {
        return Err(corruption("entity version 2 contains activity objects"));
    }
    Ok(())
}

fn validate_active_layout(
    connection: &Connection,
    expected: &Connection,
) -> Result<()> {
    create_active(expected)?;
    validate_tables(connection, expected, &["entity_active"])
        .map_err(corruption)?;
    let address = |db| index(db, "entity_active", "entity_active_address");
    if address(connection)? != address(expected)? {
        return Err(corruption("invalid entity active address index"));
    }
    Ok(())
}

fn index(
    connection: &Connection,
    table: &str,
    name: &str,
) -> Result<Vec<(String, bool, String)>> {
    let mut statement = connection
        .prepare(
            "SELECT coalesce(x.name,''),x.desc,upper(coalesce(x.coll,''))
             FROM pragma_index_list(?1) i, pragma_index_xinfo(i.name) x
             WHERE i.name=?2 AND i.partial=0 AND i.\"unique\"=0 AND x.key=1
             ORDER BY x.seqno LIMIT 8",
        )
        .map_err(corruption)?;
    statement
        .query_map([table, name], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(corruption)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(corruption)
}

fn initialize(connection: &Connection) -> Result<()> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    match existing_schema(&transaction)? {
        None => {
            create_base(&transaction)?;
            create_active(&transaction)?;
            transaction
                .execute("INSERT INTO entity_schema VALUES(1,3)", [])
                .map_err(io)?;
        }
        Some(Version::Legacy) => {
            return Err(corruption("unmigrated entity version 2"));
        }
        Some(Version::Active) => {}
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

fn create_base(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TABLE entity_schema(
           singleton INTEGER PRIMARY KEY CHECK(singleton=1),
           version INTEGER NOT NULL);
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

fn create_active(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "CREATE TABLE entity_active(
           kind TEXT NOT NULL,
           namespace TEXT NOT NULL CHECK(length(CAST(namespace AS BLOB))<=64),
           owner TEXT NOT NULL CHECK(length(CAST(owner AS BLOB))<=32),
           k TEXT NOT NULL CHECK(length(CAST(k AS BLOB))<=32),
           state TEXT CHECK(length(CAST(state AS BLOB))<=64),
           PRIMARY KEY(kind,namespace,owner,k),
           FOREIGN KEY(namespace,owner,k)
             REFERENCES entities(namespace,owner,k) ON DELETE CASCADE
         ) WITHOUT ROWID;
         CREATE INDEX entity_active_address ON entity_active(
           namespace COLLATE BINARY,owner COLLATE BINARY,k COLLATE BINARY);",
        )
        .map_err(io)
}
