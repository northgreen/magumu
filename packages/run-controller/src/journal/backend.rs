//! 来源锁、只读磁盘探针与 SQLite 发布前的耐久屏障。
use super::entities::EntityJournal;
use crate::{Result, Snapshot};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Root {
    pub(super) identity: Vec<u8>,
    pub(super) generation: u64,
    pub(super) sequence: u64,
    pub(super) next_id: u64,
}

pub(super) fn database_path(source: &Path) -> Result<PathBuf> {
    let database = source.with_extension("sqlite");
    if source.file_name().is_none()
        || source == database
        || source == source.with_extension("lock")
    {
        return Err(io("expected a distinct JSONL source path"));
    }
    Ok(database)
}

pub(super) fn exists(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn acquire_lock(source: &Path) -> Result<File> {
    std::fs::create_dir_all(parent(source))?;
    let lock = private_options()
        .create(true)
        .append(true)
        .read(true)
        .open(source.with_extension("lock"))?;
    lock.try_lock().map_err(|error| {
        io(format!(
            "journal is already in use or cannot be locked: {error}"
        ))
    })?;
    Ok(lock)
}

pub(super) fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

pub(super) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(super) fn open_existing(path: &Path) -> Result<(EntityJournal, Snapshot)> {
    // EntityJournal::open 可创建新库；已发布路径先通过只读验证。
    let _ = read_root(path)?;
    EntityJournal::open(path)
}

pub(super) fn read_latest(path: &Path) -> Result<Snapshot> {
    let _ = read_root(path)?;
    EntityJournal::read_snapshot(path)
}

pub(super) fn durable_generation(path: &Path) -> Result<u64> {
    Ok(read_root(path)?.generation)
}

pub(super) fn read_root(path: &Path) -> Result<Root> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(io("checkpoint database must be a regular file"));
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io)?;
    let transaction = connection.unchecked_transaction().map_err(io)?;
    validate_tables(&transaction)?;
    let root = root(&transaction)?;
    transaction.commit().map_err(io)?;
    Ok(root)
}

fn validate_tables(connection: &Connection) -> Result<()> {
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(io)?;
    if version != 1 {
        return Err(io(format!("unsupported history root version {version}")));
    }
    for table in [
        "history_identity",
        "commits",
        "messages",
        "tombstones",
        "chunks",
        "entity_schema",
        "entity_head",
        "entities",
        "entity_chunks",
        "root_versions",
        "entity_versions",
        "entity_version_chunks",
    ] {
        let present: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
             WHERE type='table' AND name=?1)",
                [table],
                |row| row.get(0),
            )
            .map_err(io)?;
        if !present {
            return Err(io(format!("missing checkpoint table {table}")));
        }
    }
    let entity_version: u32 = connection
        .query_row(
            "SELECT version FROM entity_schema WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(io)?;
    if entity_version != 2 {
        return Err(io(format!(
            "unsupported entity root version {entity_version}"
        )));
    }
    Ok(())
}

fn root(connection: &Connection) -> Result<Root> {
    let identity: Vec<u8> = connection
        .query_row("SELECT identity FROM history_identity", [], |row| {
            row.get(0)
        })
        .map_err(io)?;
    let (generation, sequence, next_id): (u64, Vec<u8>, Vec<u8>) = connection
        .query_row(
            "SELECT generation,seq,next_id FROM entity_head
             WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(io)?;
    if identity.len() != 32 || generation == 0 {
        return Err(io("invalid checkpoint root identity or generation"));
    }
    Ok(Root {
        identity,
        generation,
        sequence: number(&sequence)?,
        next_id: number(&next_id)?,
    })
}

fn number(bytes: &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| {
        io("invalid checkpoint high-water encoding")
    })?))
}

pub(super) fn checkpoint(database: &EntityJournal) -> Result<()> {
    let state: (i64, i64, i64) = database
        .connection()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(io)?;
    if state != (0, 0, 0) {
        return Err(io(format!(
            "WAL truncate checkpoint incomplete: {state:?}"
        )));
    }
    Ok(())
}

pub(super) fn sync_file(path: &Path) -> Result<()> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()?;
    Ok(())
}

pub(super) fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    // Windows 的标准文件句柄未提供可移植的目录同步操作。
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn io(error: impl std::fmt::Display) -> crate::Error {
    crate::Error::Io(format!("journal checkpoint: {error}"))
}
