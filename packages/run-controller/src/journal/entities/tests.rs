//! 临时目录中的属性回归；由主线程统一执行构建及测试。
mod archive;
mod extra;
mod fixtures;
mod schema;
use super::*;
use fixtures::{equivalent, fixture};
use proptest::prelude::*;
use rusqlite::params;

fn generation(journal: &EntityJournal) -> u64 {
    journal
        .connection()
        .query_row("SELECT generation FROM entity_head", [], |row| row.get(0))
        .unwrap()
}
fn watch_changes(journal: &EntityJournal) {
    journal
        .connection()
        .execute_batch(
            "CREATE TEMP TABLE mutations(kind TEXT);
         CREATE TEMP TRIGGER inserted AFTER INSERT ON main.entities
         BEGIN INSERT INTO mutations VALUES('insert'); END;
         CREATE TEMP TRIGGER deleted AFTER DELETE ON main.entities
         BEGIN INSERT INTO mutations VALUES('delete'); END;",
        )
        .unwrap();
}
fn changes(journal: &EntityJournal) -> usize {
    journal
        .connection()
        .query_row("SELECT count(*) FROM mutations", [], |row| row.get(0))
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn typed_roundtrip_removal_reorder_and_idempotence(
        text in "[a-z中🙂\"\\\\\n]{1,80}", sequence in any::<u64>(),
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("entities.sqlite");
        let (mut journal, empty) = EntityJournal::open(&path).unwrap();
        prop_assert_eq!(empty.sequence, 0);
        let mut snapshot = fixture(&text, sequence);
        journal.append(&snapshot).unwrap();
        equivalent(&snapshot, &fields::restore(journal.connection()).unwrap());
        watch_changes(&journal);
        let head = generation(&journal);
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(changes(&journal), 0);
        prop_assert_eq!(generation(&journal), head);

        snapshot.notices[1].push('新');
        journal.append(&snapshot).unwrap();
        prop_assert_eq!(changes(&journal), 2);
        prop_assert_eq!(generation(&journal), head + 1);
        journal.connection().execute("DELETE FROM mutations", []).unwrap();
        snapshot.notices.swap(0,1);
        snapshot.sessions.get_mut(&7).unwrap().messages.rotate_left(1);
        snapshot.sessions.get_mut(&7).unwrap().summaries.clear();
        snapshot.runs.get_mut(&11).unwrap().requests.rotate_left(1);
        snapshot.sessions.get_mut(&7).unwrap().recovery.materialized = None;
        snapshot.runs.remove(&12);
        snapshot.sessions.remove(&8);
        journal.append(&snapshot).unwrap();
        equivalent(&snapshot, &fields::restore(journal.connection()).unwrap());
        let orphaned: usize = journal.connection().query_row(
            "SELECT count(*) FROM entities WHERE owner IN ('8','12')", [],
            |row| row.get(0),
        ).unwrap();
        prop_assert_eq!(orphaned, 0);
        drop(journal);
        let (_, restored) = EntityJournal::open(&path).unwrap();
        equivalent(&snapshot, &restored);
    }

    #[test]
    fn hash_and_chunk_bytes_preserve_large_unicode(repeats in 6000usize..9000) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large.sqlite");
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let text = "中🙂\\\"\n".repeat(repeats);
        let snapshot = fixture(&text, u64::MAX);
        journal.append(&snapshot).unwrap();
        let encoded = serde_json::to_vec(&text).unwrap();
        let mut statement = journal.connection().prepare(
            "SELECT body FROM entity_chunks WHERE namespace='notices'
             AND owner='' AND k='00000000000000000000' ORDER BY ordinal",
        ).unwrap();
        let mut rows = statement.query([]).unwrap();
        let mut actual = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let chunk: Vec<u8> = row.get(0).unwrap();
            prop_assert!(chunk.len() <= codec::CHUNK_BYTES);
            actual.extend_from_slice(&chunk);
        }
        prop_assert_eq!(actual, encoded);
        let (digest,length): (Vec<u8>,u64) = journal.connection().query_row(
            "SELECT fingerprint,bytes FROM entities WHERE namespace='notices'
             AND owner='' AND k='00000000000000000000'", [],
            |row| Ok((row.get(0)?,row.get(1)?)),
        ).unwrap();
        prop_assert_eq!((digest,length),codec::fingerprint(&text).unwrap());
        equivalent(&snapshot,&fields::restore(journal.connection()).unwrap());
    }
}

#[test]
fn transaction_failure_preserves_old_head_rows_and_membership() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rollback.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let old = fixture("原文", 4);
    journal.append(&old).unwrap();
    let head = generation(&journal);
    journal
        .connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_chunk BEFORE INSERT ON main.entity_chunks
         WHEN new.namespace='notices' AND new.k='00000000000000000001'
         BEGIN SELECT RAISE(ABORT,'injected storage failure'); END;",
        )
        .unwrap();
    let mut next = fixture("新文", 5);
    next.sessions.remove(&8);
    next.next_id = 1000;
    let error = journal.append(&next).unwrap_err();
    assert!(matches!(error, crate::Error::Io(_)));
    assert_eq!(generation(&journal), head);
    equivalent(&old, &fields::restore(journal.connection()).unwrap());
    journal
        .connection()
        .execute_batch("DROP TRIGGER fail_chunk")
        .unwrap();
    journal
        .connection()
        .execute_batch("PRAGMA query_only=ON")
        .unwrap();
    assert!(matches!(journal.append(&next), Err(crate::Error::Io(_))));
    journal
        .connection()
        .execute_batch("PRAGMA query_only=OFF")
        .unwrap();
    equivalent(&old, &fields::restore(journal.connection()).unwrap());
    drop(journal);
    let (_, restored) = EntityJournal::open(&path).unwrap();
    equivalent(&old, &restored);
}

#[test]
fn raw_import_streams_field_tokens_and_rolls_back_parser_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (mut source, _) =
        EntityJournal::open(&directory.path().join("source.sqlite")).unwrap();
    let snapshot = fixture(&"中🙂\n".repeat(9000), 17);
    source.append(&snapshot).unwrap();
    let target_path = directory.path().join("target.sqlite");
    let (mut target, _) = EntityJournal::open(&target_path).unwrap();
    target
        .import_record(|sink| {
            let mut statement = source.connection().prepare(
            "SELECT namespace,owner,k FROM entities ORDER BY namespace,owner,k",
        ).map_err(io)?;
            let mut rows = statement.query([]).map_err(io)?;
            while let Some(row) = rows.next().map_err(io)? {
                let namespace: String = row.get(0).map_err(io)?;
                let owner: String = row.get(1).map_err(io)?;
                let key: String = row.get(2).map_err(io)?;
                sink.begin(&namespace, &owner, &key)?;
                let mut chunks = source
                    .connection()
                    .prepare(
                        "SELECT body FROM entity_chunks WHERE namespace=?1
                 AND owner=?2 AND k=?3 ORDER BY ordinal",
                    )
                    .map_err(io)?;
                let mut pieces =
                    chunks.query(params![namespace, owner, key]).map_err(io)?;
                while let Some(piece) = pieces.next().map_err(io)? {
                    let bytes: Vec<u8> = piece.get(0).map_err(io)?;
                    for fragment in bytes.chunks(13) {
                        sink.chunk(fragment)?;
                    }
                }
                sink.end()?;
            }
            Ok(Some((snapshot.sequence, snapshot.next_id)))
        })
        .unwrap();
    equivalent(&snapshot, &fields::restore(target.connection()).unwrap());
    let head = generation(&target);
    let error = target
        .import_record(|sink| {
            sink.begin("notices", "", "00000000000000000000")?;
            sink.chunk(b"\"partial")?;
            Err(io("injected tokenizer I/O failure"))
        })
        .unwrap_err();
    assert!(matches!(error, crate::Error::Io(_)));
    assert_eq!(generation(&target), head);
    drop(target);
    let (_, restored) = EntityJournal::open(&target_path).unwrap();
    equivalent(&snapshot, &restored);
}

#[test]
fn durability_permissions_versions_and_corrupt_chunks_are_explicit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("policy.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let connection = journal.connection();
    let mode: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    for (name, expected) in [
        ("synchronous", 2),
        ("mmap_size", 0),
        ("cache_size", -4096),
        ("user_version", 2),
    ] {
        let actual: i64 = connection
            .pragma_query_value(None, name, |row| row.get(0))
            .unwrap();
        assert_eq!(actual, expected);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    journal.append(&fixture("原文", 1)).unwrap();
    journal
        .connection()
        .execute(
            "UPDATE entity_chunks SET body=x'22' WHERE namespace='notices'
         AND k='00000000000000000000' AND ordinal=0",
            [],
        )
        .unwrap();
    assert!(matches!(
        fields::restore(journal.connection()),
        Err(crate::Error::Io(_))
    ));
    journal
        .connection()
        .execute("UPDATE entity_schema SET version=3", [])
        .unwrap();
    drop(journal);
    assert!(matches!(
        EntityJournal::open(&path),
        Err(crate::Error::Io(_))
    ));
}
