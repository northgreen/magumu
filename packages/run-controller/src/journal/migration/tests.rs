//! 迁移只操作临时夹具；原始字节和最终根分别验证。
use super::*;
use crate::journal::{Journal, write_snapshot};
use proptest::prelude::*;

fn golden(snapshot: &Snapshot) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_snapshot(&mut bytes, snapshot).unwrap();
    bytes
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    #[test]
    fn migration_retains_exact_source_and_latest_complete_root(
        text in "[a-z\"\\\\\n中]{0,256}",
        sequence in 2u64..1000,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("session.jsonl");
        let first = Snapshot {
            sequence: 1, notices: vec!["older".into(), "removed".into()],
            ..Snapshot::default()
        };
        let latest = Snapshot {
            sequence, next_id: 99, notices: vec![text],
            ..Snapshot::default()
        };
        let mut bytes = golden(&first);
        bytes.extend_from_slice(b" \t\r\n\n");
        bytes.extend_from_slice(&golden(&latest));
        bytes.extend_from_slice(b"{\"sequence\":9999,\"sessions\":{");
        std::fs::write(&source, &bytes).unwrap();
        let (_, restored) = Journal::open(&source).unwrap();
        prop_assert_eq!(restored.sequence, sequence);
        prop_assert_eq!(restored.next_id, 99);
        prop_assert_eq!(&restored.notices, &latest.notices);
        prop_assert_eq!(std::fs::read(&source).unwrap(), bytes);
        prop_assert!(source.with_extension("sqlite").is_file());
        let staging = Staging::new(&source.with_extension("sqlite"));
        prop_assert!(!staging.manifest.exists());
        for path in staging.artifacts() {
            prop_assert!(!path.exists());
        }
    }
}

#[test]
fn complete_bad_record_keeps_source_and_retries_after_repair() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let mut bytes = golden(&Snapshot::default());
    bytes.extend_from_slice(b"{bad complete root}\n");
    std::fs::write(&source, &bytes).unwrap();
    assert!(matches!(Journal::open(&source), Err(crate::Error::Io(_))));
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    assert!(!source.with_extension("sqlite").exists());
    let repaired = Snapshot {
        sequence: 7,
        notices: vec!["repaired".into()],
        ..Snapshot::default()
    };
    std::fs::write(&source, golden(&repaired)).unwrap();
    assert_eq!(Journal::open(&source).unwrap().1.sequence, 7);
}

#[test]
fn identified_unpublished_database_is_rebuilt_from_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let destination = source.with_extension("sqlite");
    let latest = Snapshot {
        sequence: 9,
        notices: vec!["source wins".into()],
        ..Snapshot::default()
    };
    std::fs::write(&source, golden(&latest)).unwrap();
    let staging = Staging::new(&destination);
    let manifest = Manifest {
        identifier: IDENTIFIER.into(),
        source: absolute_name(&source).unwrap(),
        destination: absolute_name(&destination).unwrap(),
        source_state: None,
    };
    let mut marker = File::create(&staging.manifest).unwrap();
    write_manifest_line(&mut marker, &manifest).unwrap();
    // 模拟导入尚未完成时进程退出，临时库和 WAL 均未发布。
    std::fs::write(&staging.temporary, b"partial database").unwrap();
    std::fs::write(suffix(&staging.temporary, "-wal"), b"partial WAL").unwrap();
    drop(marker);
    let (_, restored) = Journal::open(&source).unwrap();
    assert_eq!(restored.sequence, 9);
    assert_eq!(restored.notices, latest.notices);
    assert!(!staging.manifest.exists());
}

#[test]
fn foreign_temporary_or_identifier_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let staging = Staging::new(&source.with_extension("sqlite"));
    std::fs::write(&staging.temporary, b"user content").unwrap();
    assert!(matches!(Journal::open(&source), Err(crate::Error::Io(_))));
    assert_eq!(std::fs::read(&staging.temporary).unwrap(), b"user content");
    std::fs::write(&staging.manifest, b"{\"identifier\":\"foreign\"}\n")
        .unwrap();
    assert!(matches!(Journal::open(&source), Err(crate::Error::Io(_))));
    assert_eq!(std::fs::read(&staging.temporary).unwrap(), b"user content");
    assert_eq!(
        std::fs::read(&staging.manifest).unwrap(),
        b"{\"identifier\":\"foreign\"}\n"
    );
}

#[test]
fn published_database_stays_authoritative_after_source_changes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    let snapshot = Snapshot {
        sequence: 11,
        notices: vec!["published".into()],
        ..Snapshot::default()
    };
    std::fs::write(&source, golden(&snapshot)).unwrap();
    let (journal, _) = Journal::open(&source).unwrap();
    drop(journal);
    std::fs::write(&source, b"legacy file changed after publish\n").unwrap();
    let (_, restored) = Journal::open(&source).unwrap();
    assert_eq!(restored.sequence, snapshot.sequence);
    assert_eq!(restored.notices, snapshot.notices);
    assert_eq!(
        std::fs::read(&source).unwrap(),
        b"legacy file changed after publish\n"
    );
}

#[test]
fn empty_source_is_kept_and_readonly_probe_keeps_generation() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("session.jsonl");
    std::fs::write(&source, []).unwrap();
    let (journal, _) = Journal::open(&source).unwrap();
    let before = Journal::durable_generation(&source).unwrap();
    assert_eq!(Journal::read_latest(&source).unwrap().sequence, 0);
    assert_eq!(Journal::durable_generation(&source).unwrap(), before);
    assert_eq!(std::fs::metadata(&source).unwrap().len(), 0);
    drop(journal);
}

#[test]
fn wal_checkpoint_fails_while_an_external_reader_holds_old_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("temporary.sqlite");
    let (mut database, _) = EntityJournal::open(&path).unwrap();
    database.append(&Snapshot::default()).unwrap();
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader
        .execute_batch("BEGIN; SELECT * FROM entity_head;")
        .unwrap();
    database
        .append(&Snapshot {
            sequence: 3,
            ..Snapshot::default()
        })
        .unwrap();
    assert!(matches!(
        backend::checkpoint(&database),
        Err(crate::Error::Io(_))
    ));
    reader.execute_batch("ROLLBACK").unwrap();
    backend::checkpoint(&database).unwrap();
    drop(database);
    backend::sync_file(&path).unwrap();
    assert_eq!(EntityJournal::read_snapshot(&path).unwrap().sequence, 3);
}

#[test]
fn migration_archives_unreferenced_messages_before_selective_startup() {
    use magumu_session_api::history::{BodyField, HistoryScope, PageBudget};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("legacy.jsonl");
    let text = "保留历史 e\u{301}🙂";
    let mut snapshot = Snapshot {
        next_id: 8,
        ..Snapshot::default()
    };
    snapshot.sessions.insert(
        7,
        crate::Session {
            id: 7,
            messages: vec![crate::Message::text("user", text)],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: crate::RecoveryState {
                project: crate::ProjectIdentity {
                    id: "legacy-cold".into(),
                },
                ..Default::default()
            },
        },
    );
    let original = golden(&snapshot);
    std::fs::write(&path, &original).unwrap();

    let (journal, restored) = Journal::open_referenced(&path).unwrap();
    assert!(!restored.sessions.contains_key(&7));
    assert!(journal.retained_sessions().contains(&7));
    let history = journal.history().unwrap();
    let scope = HistoryScope {
        project: "legacy-cold".into(),
        session: 7,
    };
    let view = history.latest(&scope).unwrap();
    let budget = PageBudget {
        items: 4,
        bytes: 4096,
    };
    let directory = history.directory(&view, None, budget).unwrap();
    let [entry] = directory.items.as_slice() else {
        panic!("expected one archived source");
    };
    let page = history
        .read(
            &view,
            entry.source.message,
            BodyField::Content,
            None,
            budget,
        )
        .unwrap();
    assert_eq!(page.bytes, text.as_bytes());
    assert_eq!(std::fs::read(&path).unwrap(), original);
}
