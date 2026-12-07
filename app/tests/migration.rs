//! 迁移只操作临时夹具，覆盖预览、历史、锁、备份及失败保留。
use magumu::sources::migration::{Entry, apply, preview};
use std::{fs, path::Path};

fn fixture(root: &Path) -> Entry {
    let source = root.join("next-agents");
    fs::create_dir(&source).unwrap();
    let mut config =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    config["version"] = 2.into();
    fs::write(source.join("config.json"), config.to_string()).unwrap();
    fs::write(source.join("empty.lock"), b"").unwrap();
    fs::write(
        source.join("history.jsonl"),
        format!(
            "{}\nPARTIAL",
            serde_json::to_string(&magumu_run_controller::Snapshot::default())
                .unwrap()
        ),
    )
    .unwrap();
    Entry {
        source,
        destination: root.join("magumu"),
    }
}

#[test]
fn preview_is_read_only_and_apply_preserves_original_history_and_backup() {
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    let before = fs::read(entry.source.join("history.jsonl")).unwrap();
    assert_eq!(preview(&entry).unwrap(), 3);
    assert!(!entry.destination.exists());
    assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 1);
    let receipt = apply(&entry).unwrap();
    for root in [
        &entry.source,
        &entry.destination,
        &receipt.backup.join("original"),
    ] {
        assert_eq!(fs::read(root.join("history.jsonl")).unwrap(), before);
    }
    let original = fs::read(entry.source.join("config.json")).unwrap();
    assert_eq!(
        original,
        fs::read(receipt.backup.join("original/config.json")).unwrap()
    );
    let migrated: serde_json::Value = serde_json::from_slice(
        &fs::read(entry.destination.join("config.json")).unwrap(),
    )
    .unwrap();
    assert!(migrated.get("version").is_none());
    assert!(receipt.backup.join("manifest.json").is_file());
    assert!(apply(&entry).is_err());
}

#[test]
fn held_journal_lock_and_invalid_config_publish_nothing() {
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(entry.source.join("empty.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    assert!(apply(&entry).unwrap_err().to_string().contains("正在使用"));
    assert!(!entry.destination.exists());
    drop(lock);
    fs::write(entry.source.join("config.json"), r#"{"unknown":true}"#).unwrap();
    assert!(apply(&entry).is_err());
    assert!(!entry.destination.exists());
    assert!(entry.source.join("history.jsonl").is_file());
    assert!(fs::read_dir(temporary.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("magumu-backup-")
    }));
}

#[test]
fn sqlite_wal_snapshot_is_valid_and_active_writer_is_rejected() {
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    let database =
        rusqlite::Connection::open(entry.source.join("facts.sqlite3")).unwrap();
    database
        .execute_batch(concat!(
            "PRAGMA journal_mode=WAL;",
            "CREATE TABLE facts(value TEXT);",
            "INSERT INTO facts VALUES ('迁移历史');",
            "BEGIN IMMEDIATE;"
        ))
        .unwrap();
    assert!(apply(&entry).is_err());
    assert!(!entry.destination.exists());
    database.execute_batch("ROLLBACK").unwrap();
    let receipt = apply(&entry).unwrap();
    let migrated =
        rusqlite::Connection::open(receipt.destination.join("facts.sqlite3"))
            .unwrap();
    let text: String = migrated
        .query_row("SELECT value FROM facts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(text, "迁移历史");
    let original: String = database
        .query_row("SELECT value FROM facts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(original, text);
}

#[cfg(unix)]
#[test]
fn symlink_and_special_file_boundaries_are_explicit() {
    use std::os::unix::fs::symlink;
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    symlink("config.json", entry.source.join("alias")).unwrap();
    assert!(preview(&entry).is_err());
    assert!(!entry.destination.exists());
}

#[cfg(unix)]
#[test]
fn dangling_target_is_preserved_and_never_replaced() {
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    std::os::unix::fs::symlink("missing", &entry.destination).unwrap();
    assert!(preview(&entry).is_err());
    assert_eq!(
        fs::read_link(&entry.destination).unwrap(),
        Path::new("missing")
    );
}

#[test]
fn absent_target_parent_is_created_only_by_apply() {
    let temporary = tempfile::tempdir().unwrap();
    let source = temporary.path().join("old/state");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("bytes"), b"history").unwrap();
    let destination = temporary.path().join("new/state");
    let entry = Entry {
        source,
        destination,
    };
    assert_eq!(preview(&entry).unwrap(), 1);
    assert!(!temporary.path().join("new").exists());
    let receipt = apply(&entry).unwrap();
    assert_eq!(
        fs::read(receipt.destination.join("bytes")).unwrap(),
        b"history"
    );
}

#[test]
fn nested_platform_state_rejects_corrupt_complete_journal_line() {
    let temporary = tempfile::tempdir().unwrap();
    let entry = fixture(temporary.path());
    fs::create_dir(entry.source.join("state")).unwrap();
    fs::write(entry.source.join("state/broken.jsonl"), b"broken\n").unwrap();
    assert!(
        apply(&entry)
            .unwrap_err()
            .to_string()
            .contains("完整行损坏")
    );
    assert!(!entry.destination.exists());
    assert_eq!(
        fs::read(entry.source.join("state/broken.jsonl")).unwrap(),
        b"broken\n"
    );
}
