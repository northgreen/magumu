//! 同连接实体附加表、版本迁移与私有文件权限。
mod legacy;

use super::super::history::{HistoryStore, schema as history_schema};
use super::{fields, io, run_locator};
use crate::{Result, Snapshot};
use history_schema::validate_tables;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::Path;

pub(super) const HISTORY_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const HISTORY_METADATA_BYTES: usize = 16 * 1024;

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
    RunLocator,
}

pub(super) fn open(
    path: &Path,
    restore: fn(&Connection) -> Result<Snapshot>,
) -> Result<(HistoryStore, Snapshot)> {
    let (history, restored) = open_database(path, upgrade)?;
    let snapshot = match restored {
        Some(snapshot) => snapshot,
        None => restore(&history.connection)?,
    };
    Ok((history, snapshot))
}

/// Defer unreferenced session bodies after the one-time legacy upgrade.
pub(super) fn open_referenced(
    path: &Path,
) -> Result<(
    HistoryStore,
    Snapshot,
    std::collections::BTreeSet<crate::Id>,
)> {
    let (history, restored) = open_database(path, upgrade)?;
    let (snapshot, retained) = match restored {
        Some(snapshot) => (snapshot, std::collections::BTreeSet::new()),
        None => fields::restore_referenced_sessions(&history.connection)?,
    };
    Ok((history, snapshot, retained))
}

pub(super) fn open_referenced_with_retired_runs(
    path: &Path,
) -> Result<(
    HistoryStore,
    Snapshot,
    std::collections::BTreeSet<crate::Id>,
    super::RunPayloadResidency,
)> {
    let (history, restored) = open_database(path, upgrade)?;
    let (snapshot, sessions, runs) = match restored {
        Some(snapshot) => (snapshot, Default::default(), Default::default()),
        None => {
            fields::restore_referenced_with_retired_runs(&history.connection)?
        }
    };
    Ok((history, snapshot, sessions, runs))
}

pub(super) fn open_current(path: &Path) -> Result<HistoryStore> {
    open_database(path, |_, _| {
        Err(io("selected startup requires a current entity schema"))
    })
    .map(|(history, _)| history)
}

fn open_database(
    path: &Path,
    restore_legacy: impl FnOnce(&Path, Version) -> Result<Snapshot>,
) -> Result<(HistoryStore, Option<Snapshot>)> {
    if path.as_os_str().is_empty()
        || path.to_str().is_some_and(|p| p.starts_with("file:"))
        || path == Path::new(":memory:")
    {
        return Err(io("expected a concrete checkpoint path"));
    }
    let restored = match preflight(path)? {
        Some(version @ (Version::Legacy | Version::Active)) => {
            Some(restore_legacy(path, version)?)
        }
        _ => None,
    };
    secure_file(path)?;
    let history = HistoryStore::open(
        path,
        HISTORY_CHUNK_BYTES,
        HISTORY_METADATA_BYTES,
        4096,
    )
    .map_err(io)?;
    #[cfg(unix)]
    private_sidecars(path)?;
    initialize(&history.connection)?;
    Ok((history, restored))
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

fn upgrade(path: &Path, previous: Version) -> Result<Snapshot> {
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
    history_schema::validate_schema(&transaction).map_err(corruption)?;
    if existing_schema(&transaction)? != Some(previous) {
        return Err(corruption("legacy schema changed during open"));
    }
    let snapshot = legacy::upgrade(&transaction, previous)?;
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

pub(super) fn validate_repair_root(connection: &Connection) -> Result<()> {
    let history_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(io)?;
    if history_version != history_schema::VERSION
        || existing_schema(connection)? != Some(Version::RunLocator)
    {
        return Err(corruption("archive repair requires current schemas"));
    }
    history_schema::validate_schema(connection).map_err(corruption)?;
    let rooted: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entity_head h JOIN root_versions r
             USING(generation,seq,next_id) WHERE h.singleton=1
                AND h.generation>0 AND typeof(h.seq)='blob' AND length(h.seq)=8
                AND typeof(h.next_id)='blob' AND length(h.next_id)=8)",
            [],
            |row| row.get(0),
        )
        .map_err(io)?;
    if !rooted {
        return Err(corruption("missing durable entity root"));
    }
    Ok(())
}

fn validate_history_version(connection: &Connection) -> Result<()> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(io)?;
    if !matches!(version, 1..=history_schema::VERSION) {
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
        4 => Ok(Version::RunLocator),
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
        Version::Legacy => validate_legacy_layout(connection)?,
        _ => validate_active_layout(connection, &expected)?,
    }
    validate_run_locator(connection, &expected, version)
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

fn validate_run_locator(
    connection: &Connection,
    expected: &Connection,
    version: Version,
) -> Result<()> {
    if version != Version::RunLocator {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE lower(name)
             IN ('entity_message_runs','entity_message_runs_lookup'))",
                [],
                |row| row.get(0),
            )
            .map_err(corruption)?;
        if exists {
            return Err(corruption("unexpected run locator objects"));
        }
        return Ok(());
    }
    run_locator::create(expected)?;
    validate_tables(connection, expected, &["entity_message_runs"])
        .map_err(corruption)?;
    let lookup =
        |db| index(db, "entity_message_runs", "entity_message_runs_lookup");
    if lookup(connection)? != lookup(expected)? {
        return Err(corruption("invalid run locator index"));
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
            run_locator::create(&transaction)?;
            transaction
                .execute("INSERT INTO entity_schema VALUES(1,4)", [])
                .map_err(io)?;
        }
        Some(Version::Legacy | Version::Active) => {
            return Err(corruption("unmigrated entity schema"));
        }
        Some(Version::RunLocator) => {}
    }
    transaction.commit().map_err(io)?;
    connection
        .execute_batch(
            "CREATE TEMP TABLE seen(
               namespace TEXT NOT NULL, owner TEXT NOT NULL, k TEXT NOT NULL,
               PRIMARY KEY(namespace,owner,k)) WITHOUT ROWID;
             CREATE TEMP TABLE retained_message_prefix(
                owner TEXT PRIMARY KEY, end_key TEXT NOT NULL) WITHOUT ROWID;
             CREATE TEMP TABLE retained_sessions(
                owner TEXT PRIMARY KEY) WITHOUT ROWID;
              CREATE TEMP TABLE retained_runs(
                 owner TEXT PRIMARY KEY) WITHOUT ROWID;
              CREATE TEMP VIEW unseen_entities AS
               SELECT e.namespace,e.owner,e.k FROM main.entities e
               WHERE NOT EXISTS(
                 SELECT 1 FROM seen s WHERE s.namespace=e.namespace
                   AND s.owner=e.owner AND s.k=e.k)
               AND NOT (e.namespace='session.messages' AND EXISTS(
                 SELECT 1 FROM retained_message_prefix p
                 WHERE p.owner=e.owner AND e.k<p.end_key))
               AND NOT EXISTS (
                 SELECT 1 FROM retained_sessions r WHERE r.owner=CASE
                   WHEN e.namespace='sessions' AND e.owner='' THEN e.k
                   WHEN e.namespace IN ('session','recovery','materialized')
                     OR e.namespace GLOB 'session.*'
                     OR e.namespace GLOB 'recovery.*'
                     OR e.namespace GLOB 'materialized.*' THEN e.owner
                  END)
                AND NOT EXISTS (
                  SELECT 1 FROM retained_runs r WHERE r.owner=CASE
                    WHEN e.namespace='runs' AND e.owner='' THEN e.k
                    WHEN e.namespace='run' OR e.namespace GLOB 'run.*'
                      THEN e.owner
                  END);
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
