//! Closed SQLite seed copies and untimed storage-shape verification.
use super::report::{Result, Samples};
use magumu_run_controller::{Journal, Snapshot};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

const TABLES: &[&str] = &[
    "messages",
    "chunks",
    "commits",
    "tombstones",
    "entities",
    "entity_chunks",
    "root_versions",
    "entity_versions",
    "entity_version_chunks",
];

#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    generation: u64,
    rows: Vec<(&'static str, usize)>,
}

impl Shape {
    pub fn read(path: &Path) -> Result<Self> {
        let connection = Connection::open_with_flags(
            path.with_extension("sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut rows = Vec::with_capacity(TABLES.len());
        for &table in TABLES {
            // Names come from the fixed schema list above.
            let count: usize = connection.query_row(
                &format!("SELECT count(*) FROM {table}"),
                [],
                |row| row.get(0),
            )?;
            rows.push((table, count));
        }
        Ok(Self {
            generation: Journal::durable_generation(path)?,
            rows,
        })
    }

    pub fn record(&self, scale: usize, samples: &mut Samples) -> Result<()> {
        samples.count(
            scale,
            "managed_start_generation",
            self.generation.try_into()?,
        );
        for &(table, rows) in &self.rows {
            samples.count(scale, &format!("managed_start_{table}_rows"), rows);
        }
        Ok(())
    }
}

pub struct Seed {
    database: PathBuf,
    shape: Shape,
}

impl Seed {
    pub fn create(directory: &Path, snapshot: &Snapshot) -> Result<Self> {
        let path = directory.join("managed-seed.jsonl");
        let (mut journal, _) = Journal::open(&path)?;
        journal.append(snapshot)?;
        drop(journal);
        let shape = Shape::read(&path)?;
        seal(&path)?;
        let database = path.with_extension("sqlite");
        eprintln!(
            "storage seed: {} bytes, {} tables, generation {}",
            std::fs::metadata(&database)?.len(),
            shape.rows.len(),
            shape.generation,
        );
        Ok(Self { database, shape })
    }

    pub fn restore(&self, directory: &Path) -> Result<PathBuf> {
        closed(&self.database)?;
        let path = directory.join("managed.jsonl");
        std::fs::copy(&self.database, path.with_extension("sqlite"))?;
        closed(&path)?;
        assert_eq!(Shape::read(&path)?, self.shape);
        seal(&path)?;
        Ok(path)
    }
}

pub(super) fn seal(path: &Path) -> Result<()> {
    let connection = Connection::open(path.with_extension("sqlite"))?;
    let checkpoint: (u64, u64, u64) =
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    assert_eq!(checkpoint, (0, 0, 0));
    drop(connection);
    closed(path)
}

pub fn closed(path: &Path) -> Result<()> {
    for extension in ["sqlite-wal", "sqlite-shm"] {
        if path.with_extension(extension).exists() {
            return Err(format!("closed seed has sidecar: {extension}").into());
        }
    }
    Ok(())
}
