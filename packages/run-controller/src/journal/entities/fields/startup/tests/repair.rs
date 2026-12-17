use super::*;
use crate::SourceRef;
use crate::journal::history::{
    HistoryStore, MetadataKey,
    snapshot::repair::{RepairError, RepairEvidence, restore_interior_gap},
};
use magumu_session_api::history::{FrozenView, HistoryError};
use rusqlite::{Transaction, params};

const GAP: usize = 1;

struct Fixture {
    _temp: tempfile::TempDir,
    path: std::path::PathBuf,
    history: HistoryStore,
    scope: HistoryScope,
    sources: Vec<SourceRef>,
}

impl Fixture {
    fn new(deleted: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("repair.jsonl");
        let mut seed = persist_sessions(&path, "original first source");
        let (mut journal, _) = Journal::open(&path).unwrap();
        seed.sessions.get_mut(&9).unwrap().messages.extend([
            Message::text("assistant", "repaired source 🙂"),
            Message::text("user", "third source"),
            Message::text("assistant", "fourth source"),
        ]);
        register_appended_sources(&mut seed).unwrap();
        let session = seed.sessions.get_mut(&9).unwrap();
        let sources: Vec<_> = session
            .recovery
            .sources
            .iter()
            .map(|entry| entry.reference.clone())
            .collect();
        session
            .recovery
            .deleted_sources
            .push(sources[deleted].message);
        journal.append(&seed).unwrap();
        drop(journal);
        let database_path = backend::database_path(&path).unwrap();
        let history =
            HistoryStore::open(&database_path, 16, 16 * 1024, 4096).unwrap();
        Self {
            _temp: temp,
            path,
            history,
            sources,
            scope: HistoryScope {
                project: "another-project".into(),
                session: 9,
            },
        }
    }

    fn remove_archive_row(&self, ordinal: usize, leave_tombstone: bool) {
        let source = &self.sources[ordinal];
        let db = &self.history.connection;
        db.pragma_update(None, "foreign_keys", false).unwrap();
        for table in ["chunks", "tombstones", "messages"] {
            if table == "tombstones" && leave_tombstone {
                continue;
            }
            db.execute(
                &format!("DELETE FROM {table} WHERE project=?1 AND session=?2 AND message=?3"),
                params![source.project.id, source.session.to_be_bytes(), source.message.to_be_bytes()],
            ).unwrap();
        }
        db.pragma_update(None, "foreign_keys", true).unwrap();
    }

    fn view(&self) -> FrozenView {
        self.history.latest(&self.scope).unwrap()
    }

    fn counts(&self) -> (u64, u64, u64, u64, i64) {
        self.history.connection.query_row(
            "SELECT (SELECT count(*) FROM commits), (SELECT count(*) FROM messages),
                (SELECT count(*) FROM chunks), (SELECT count(*) FROM tombstones),
                (SELECT generation FROM entity_head)", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).unwrap()
    }
}

fn read_entity(
    tx: &Transaction<'_>,
    scope: &HistoryScope,
    ordinal: usize,
) -> std::result::Result<RepairEvidence, RepairError> {
    let rooted: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM entity_head h JOIN root_versions r
         USING(generation,seq,next_id) WHERE h.singleton=1)",
            [],
            |row| row.get(0),
        )
        .map_err(|error| RepairError::EntityEvidence(error.to_string()))?;
    if !rooted {
        return Err(RepairError::EntityEvidence(
            "missing durable entity root".into(),
        ));
    }
    let owner = scope.session.to_string();
    let mut session = nested::read_session(&Reader(tx), &owner)
        .map_err(|error| RepairError::EntityEvidence(error.to_string()))?;
    let entry = session
        .recovery
        .sources
        .get(ordinal)
        .ok_or(RepairError::SourceMismatch)?;
    if session.id != scope.session
        || session.recovery.project.id != scope.project
        || session.messages.len() != session.recovery.sources.len()
    {
        return Err(RepairError::SourceMismatch);
    }
    Ok(RepairEvidence {
        deleted: session
            .recovery
            .deleted_sources
            .contains(&entry.reference.message),
        sources: session.recovery.sources,
        message: session.messages.swap_remove(ordinal),
    })
}

#[test]
fn repair_publishes_a_fresh_history_waterline_and_preserves_tombstones() {
    let fixture = Fixture::new(2);
    let old = fixture.view();
    fixture.remove_archive_row(GAP, false);
    for open in [Journal::open_referenced, Journal::open] {
        assert!(matches!(open(&fixture.path), Err(crate::Error::Io(message))
            if message.contains("non-contiguous archive ordinals")
                && message.contains("expected 1")));
    }
    let source = &fixture.sources[GAP];
    let before = fixture.counts();
    let receipt =
        Journal::repair_archive_gap(&fixture.path, GAP, source).unwrap();
    let new = fixture.history.freeze(&receipt).unwrap();
    assert_eq!(new, fixture.view());
    assert!(new.durable_waterline > old.durable_waterline);
    assert_eq!(fixture.counts().0, before.0 + 1);
    assert_eq!(fixture.counts().4, before.4);
    for address in [
        MetadataKey::Message(source.message),
        MetadataKey::Ordinal(1),
    ] {
        assert!(
            fixture
                .history
                .lookup_metadata(&old, address)
                .unwrap()
                .is_none()
        );
        let metadata = fixture
            .history
            .lookup_metadata(&new, address)
            .unwrap()
            .unwrap();
        assert_eq!(metadata.source, *source);
        assert_eq!(metadata.created_at, receipt.durable_waterline);
    }
    let budget = PageBudget {
        items: 4,
        bytes: 128,
    };
    assert!(matches!(
        fixture.history.read(
            &old,
            source.message,
            BodyField::Content,
            None,
            budget
        ),
        Err(HistoryError::MissingSource)
    ));
    let restored = fixture
        .history
        .read(&new, source.message, BodyField::Content, None, budget)
        .unwrap();
    assert_eq!(restored.bytes, "repaired source 🙂".as_bytes());
    assert!(restored.next.is_none());
    assert_eq!(
        fixture.history.version(&new, fixture.sources[2].message),
        Err(HistoryError::SourceDeleted)
    );
    drop(fixture.history);
    let (reopened, _) = Journal::open_referenced(&fixture.path).unwrap();
    let history = reopened.history().unwrap();
    assert_eq!(history.latest(&fixture.scope).unwrap(), new);
    assert!(
        history
            .lookup_metadata(&old, MetadataKey::Message(source.message))
            .unwrap()
            .is_none()
    );
    assert_eq!(history.version(&new, source.message), Ok(1));
}

#[test]
fn repair_rolls_back_commit_row_and_chunks_on_write_failure() {
    let mut fixture = Fixture::new(2);
    fixture.remove_archive_row(GAP, false);
    let before = fixture.counts();
    let old = fixture.view();
    for trigger in [
        "BEFORE INSERT ON main.messages BEGIN SELECT RAISE(ABORT, 'message'); END",
        "BEFORE INSERT ON main.chunks WHEN NEW.chunk=1 BEGIN SELECT RAISE(IGNORE); END",
    ] {
        fixture
            .history
            .connection
            .execute_batch(&format!("CREATE TEMP TRIGGER fail {trigger}"))
            .unwrap();
        assert_eq!(
            restore_interior_gap(
                &mut fixture.history,
                GAP,
                &fixture.sources[GAP],
                read_entity
            ),
            Err(RepairError::History(HistoryError::Conflict))
        );
        assert_eq!(fixture.counts(), before);
        assert_eq!(fixture.view(), old);
        fixture
            .history
            .connection
            .execute_batch("DROP TRIGGER temp.fail")
            .unwrap();
    }
    assert!(
        restore_interior_gap(
            &mut fixture.history,
            GAP,
            &fixture.sources[GAP],
            read_entity
        )
        .is_ok()
    );
}

#[test]
fn repair_rejects_wrong_keys_corrupt_entities_and_unconfirmed_appends() {
    let mut fixture = Fixture::new(2);
    fixture.remove_archive_row(GAP, false);
    let source = fixture.sources[GAP].clone();
    let before = fixture.counts();
    let mut other_project = source.clone();
    other_project.project.id = "startup-inventory".into();
    let mut other_session = source.clone();
    other_session.session = 8;
    let mut other_digest = source.clone();
    other_digest.digest ^= 1;
    for (ordinal, target) in [
        (GAP, other_project),
        (GAP, other_session),
        (GAP, other_digest),
        (GAP, fixture.sources[2].clone()),
        (2, source.clone()),
    ] {
        assert_eq!(
            restore_interior_gap(
                &mut fixture.history,
                ordinal,
                &target,
                read_entity
            ),
            Err(RepairError::SourceMismatch)
        );
    }
    assert_eq!(
        restore_interior_gap(
            &mut fixture.history,
            0,
            &fixture.sources[0],
            read_entity
        ),
        Err(RepairError::NotInterior)
    );
    assert_eq!(fixture.counts(), before);
    fixture.history.connection.execute(
        "UPDATE commits SET fingerprint=x'00' WHERE project=?1 AND session=?2
         AND seq NOT IN (SELECT created FROM messages UNION SELECT deleted FROM tombstones)",
        params![source.project.id, source.session.to_be_bytes()],
    ).unwrap();
    assert_eq!(
        restore_interior_gap(&mut fixture.history, GAP, &source, read_entity),
        Err(RepairError::UnconfirmedAppend)
    );
    corrupt_chunks(&fixture.history.connection, "session.messages", "9");
    assert!(
        matches!(restore_interior_gap(&mut fixture.history, GAP, &source, read_entity),
        Err(RepairError::EntityEvidence(message)) if !message.is_empty())
    );
    assert_eq!(fixture.counts(), before);
}

#[test]
fn repair_rejects_multiple_archive_gaps() {
    let mut fixture = Fixture::new(2);
    fixture.remove_archive_row(GAP, false);
    fixture.remove_archive_row(3, false);
    let before = fixture.counts();
    assert_eq!(
        restore_interior_gap(
            &mut fixture.history,
            GAP,
            &fixture.sources[GAP],
            read_entity
        ),
        Err(RepairError::ArchiveMismatch { ordinal: 3 })
    );
    assert_eq!(fixture.counts(), before);
}

#[test]
fn repair_rejects_deleted_source_with_or_without_the_tombstone_row() {
    let mut fixture = Fixture::new(GAP);
    for leave_tombstone in [true, false] {
        fixture.remove_archive_row(GAP, leave_tombstone);
        let before = fixture.counts();
        assert_eq!(
            restore_interior_gap(
                &mut fixture.history,
                GAP,
                &fixture.sources[GAP],
                read_entity
            ),
            Err(RepairError::Deleted)
        );
        assert_eq!(
            restore_interior_gap(
                &mut fixture.history,
                GAP,
                &fixture.sources[GAP],
                |tx, scope, ordinal| {
                    let mut evidence = read_entity(tx, scope, ordinal)?;
                    evidence.deleted = false;
                    Ok(evidence)
                }
            ),
            Err(RepairError::Deleted)
        );
        assert_eq!(fixture.counts(), before);
    }
}

#[test]
fn offline_repair_reads_only_the_target_message_and_holds_the_writer_lock() {
    let fixture = Fixture::new(2);
    fixture.remove_archive_row(GAP, false);
    let source = &fixture.sources[GAP];
    let before = fixture.counts();
    let lock = backend::acquire_lock(&fixture.path).unwrap();
    assert!(
        matches!(Journal::repair_archive_gap(&fixture.path, GAP, source),
        Err(crate::Error::Io(message)) if message.contains("already in use"))
    );
    drop(lock);
    let mut wrong = source.clone();
    wrong.digest ^= 1;
    assert!(
        matches!(Journal::repair_archive_gap(&fixture.path, GAP, &wrong),
        Err(crate::Error::Io(message)) if message.contains("SourceMismatch"))
    );
    assert_eq!(fixture.counts(), before);

    let db = &fixture.history.connection;
    db.execute(
        "UPDATE entity_chunks SET body=x'00' WHERE namespace='session.messages'
         AND owner='9' AND k=?1 AND ordinal=0",
        [format!("{:020}", GAP - 1)],
    )
    .unwrap();
    let receipt =
        Journal::repair_archive_gap(&fixture.path, GAP, source).unwrap();
    assert_eq!(receipt.durable_waterline, fixture.view().durable_waterline);
}

#[test]
fn offline_repair_does_not_create_a_missing_checkpoint() {
    let fixture = Fixture::new(2);
    let path = fixture.path.with_file_name("absent.jsonl");
    assert!(
        Journal::repair_archive_gap(&path, GAP, &fixture.sources[GAP]).is_err()
    );
    assert!(!path.with_extension("sqlite").exists());
    assert!(!path.with_extension("lock").exists());
}
