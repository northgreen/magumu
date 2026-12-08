//! 唯一 SQLite schema 与显式版本迁移；未知更高版本拒绝打开
use crate::{Error, Result};
use rusqlite::Connection;

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "foreign_keys", "ON")?;
    let version: u64 =
        db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > 3 {
        return Err(Error::Invalid("知识库schema版本高于3".into()));
    }
    db.execute_batch(SCHEMA)?;
    Ok(())
}

const SCHEMA: &str = r#"
BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS project (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), identity TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    revision INTEGER NOT NULL,
    payload TEXT NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS entry_fts USING fts5(content);
CREATE VIRTUAL TABLE IF NOT EXISTS entry_trigram USING fts5(content,tokenize='trigram');
CREATE TABLE IF NOT EXISTS revisions (
    id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY(id,revision)
);
CREATE TABLE IF NOT EXISTS tombstones (source TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS vectors (
    id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL, model TEXT NOT NULL, dims INTEGER NOT NULL,
    generation INTEGER NOT NULL, embedding TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS leases (
    job TEXT PRIMARY KEY, holder TEXT NOT NULL, generation INTEGER NOT NULL,
    expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS publications (
    job TEXT NOT NULL, generation INTEGER NOT NULL, payload TEXT NOT NULL,
    PRIMARY KEY(job,generation)
);
CREATE TABLE IF NOT EXISTS spending (
    window INTEGER PRIMARY KEY, tokens INTEGER NOT NULL, money INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS maintenance_usage (
    job TEXT NOT NULL, generation INTEGER NOT NULL,
    input_tokens INTEGER NOT NULL, output_tokens INTEGER NOT NULL,
    PRIMARY KEY(job,generation)
);
CREATE TABLE IF NOT EXISTS originals (
    source TEXT PRIMARY KEY, reference TEXT NOT NULL, payload TEXT NOT NULL,
    owner TEXT NOT NULL, task TEXT
);
CREATE VIRTUAL TABLE IF NOT EXISTS original_fts USING fts5(source UNINDEXED,content);
CREATE TABLE IF NOT EXISTS original_dependencies (
    source TEXT NOT NULL, dependency TEXT NOT NULL, reference TEXT NOT NULL,
    PRIMARY KEY(source,dependency)
);
CREATE TABLE IF NOT EXISTS original_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL UNIQUE, reference TEXT NOT NULL,
    owner TEXT NOT NULL, task TEXT
);
INSERT OR IGNORE INTO original_events(source,reference,owner,task)
    SELECT source,reference,owner,task FROM originals;
CREATE TABLE IF NOT EXISTS condition_checks (
    id INTEGER PRIMARY KEY REFERENCES entries(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL, next_check INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS semantic_usage (
    id INTEGER PRIMARY KEY, model TEXT NOT NULL, input_tokens INTEGER NOT NULL
);
PRAGMA user_version=3;
COMMIT;
"#;
