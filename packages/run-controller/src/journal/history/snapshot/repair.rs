//! Restore one interior archive row from independently verified evidence.
use super::*;
use magumu_session_api::{SourceEntry, SourcePart};
use rusqlite::{OpenFlags, Transaction, TransactionBehavior};

impl HistoryStore {
    pub(in crate::journal) fn open_for_repair(
        path: &Path,
        chunk_bytes: usize,
        metadata_bytes: usize,
    ) -> HistoryResult<Self> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(sql_error)?;
        connection
            .execute_batch(
                "PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
                 PRAGMA mmap_size=0; PRAGMA cache_size=-4096; PRAGMA temp_store=FILE;",
            )
            .map_err(sql_error)?;
        let mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .map_err(sql_error)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(HistoryError::StorageCorrupt);
        }
        let identity = connection
            .query_row(
                "SELECT identity FROM history_identity
                 WHERE typeof(identity)='blob' AND length(identity)=32
                   AND (SELECT count(*) FROM history_identity)=1",
                [],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        Ok(Self {
            connection,
            chunk_bytes,
            metadata_bytes,
            identity,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::journal) enum RepairError {
    EntityEvidence(String),
    SourceMismatch,
    NotInterior,
    ArchiveMismatch { ordinal: u64 },
    UnconfirmedAppend,
    Deleted,
    OrphanedChunks,
    History(HistoryError),
}

impl From<HistoryError> for RepairError {
    fn from(error: HistoryError) -> Self {
        Self::History(error)
    }
}

/// Evidence from the current durable entity root, independently of History.
/// The reader must verify membership and entity payload fingerprints within
/// the supplied transaction, including the deletion ledger and source list.
pub(in crate::journal) struct RepairEvidence {
    pub(in crate::journal) sources: Vec<SourceEntry>,
    pub(in crate::journal) message: Message,
    pub(in crate::journal) deleted: bool,
}

/// Repair one exact hole while the same write transaction holds the proof.
pub(in crate::journal) fn restore_interior_gap(
    history: &mut HistoryStore,
    ordinal: usize,
    source: &SourceRef,
    read_entity: impl FnOnce(
        &Transaction<'_>,
        &HistoryScope,
        usize,
    ) -> Result<RepairEvidence, RepairError>,
) -> Result<CommitReceipt, RepairError> {
    let scope = HistoryScope {
        project: source.project.id.clone(),
        session: source.session,
    };
    let tx = history
        .connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let evidence = read_entity(&tx, &scope, ordinal)?;
    verify_source(&evidence, ordinal, source)?;
    verify_gap(
        &tx,
        &scope,
        &evidence.sources,
        ordinal,
        history.metadata_bytes,
    )?;
    verify_history(&tx, source, &evidence.message)?;
    let receipt = archive(
        &tx,
        source,
        ordinal as u64,
        &evidence.message,
        history.chunk_bytes,
        history.metadata_bytes,
        b"repair-interior",
    )?;
    tx.commit().map_err(sql_error)?;
    Ok(receipt)
}

fn verify_source(
    evidence: &RepairEvidence,
    ordinal: usize,
    source: &SourceRef,
) -> Result<(), RepairError> {
    if ordinal == 0 || ordinal >= evidence.sources.len().saturating_sub(1) {
        return Err(RepairError::NotInterior);
    }
    if &evidence.sources[ordinal].reference != source
        || source.project.id.is_empty()
        || source.digest
            != magumu_context::digest(std::slice::from_ref(&evidence.message))
    {
        return Err(RepairError::SourceMismatch);
    }
    if evidence.deleted {
        return Err(RepairError::Deleted);
    }
    Ok(())
}

fn verify_history(
    tx: &Transaction<'_>,
    source: &SourceRef,
    message: &Message,
) -> Result<(), RepairError> {
    let (delete_id, _) = checkpoint_identity(b"delete", source, None)?;
    let (deleted, orphaned): (bool, bool) = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tombstones
           WHERE project=?1 AND session=?2 AND message=?3)
           OR EXISTS(SELECT 1 FROM commits WHERE txid=?4),
           EXISTS(SELECT 1 FROM chunks
           WHERE project=?1 AND session=?2 AND message=?3)",
            params![
                source.project.id,
                key(source.session),
                key(source.message),
                delete_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(sql_error)?;
    if deleted {
        return Err(RepairError::Deleted);
    }
    if orphaned {
        return Err(RepairError::OrphanedChunks);
    }
    let (txid, fingerprint) =
        checkpoint_identity(b"append", source, Some(message))?;
    let confirmed = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM commits WHERE txid=?1 AND fingerprint=?2
           AND project=?3 AND session=?4 AND seq>0)",
        params![txid, fingerprint, source.project.id, key(source.session)],
        |row| row.get::<_, bool>(0),
    ).map_err(sql_error)?;
    if !confirmed {
        return Err(RepairError::UnconfirmedAppend);
    }
    Ok(())
}

fn verify_gap(
    tx: &Transaction<'_>,
    scope: &HistoryScope,
    sources: &[SourceEntry],
    gap: usize,
    metadata_bytes: usize,
) -> Result<(), RepairError> {
    let mut statement = tx.prepare(
        "SELECT m.ordinal, m.message, substr(m.source,1,?3),length(m.source),
           EXISTS(SELECT 1 FROM commits c WHERE c.seq=m.created AND c.seq>0
             AND c.project=m.project AND c.session=m.session)
         FROM messages m WHERE m.project=?1 AND m.session=?2 ORDER BY m.ordinal",
    ).map_err(sql_error)?;
    let mut rows = statement
        .query(params![scope.project, key(scope.session), metadata_bytes])
        .map_err(sql_error)?;
    let mut previous = None;
    for (index, entry) in sources.iter().enumerate() {
        let source = &entry.reference;
        let ordinal = index as u64;
        if entry.ordinal != index
            || source.project.id != scope.project
            || source.session != scope.session
            || source.part != SourcePart::Message
            || previous.is_some_and(|id| id >= source.message)
        {
            return Err(RepairError::ArchiveMismatch { ordinal });
        }
        previous = Some(source.message);
        if index != gap {
            let row = rows.next().map_err(sql_error)?;
            verify_archive_row(row, entry, metadata_bytes)?;
        }
    }
    if let Some(row) = rows.next().map_err(sql_error)? {
        let ordinal = decode(&row.get::<_, Vec<u8>>(0).map_err(sql_error)?)?;
        return Err(RepairError::ArchiveMismatch { ordinal });
    }
    Ok(())
}

fn verify_archive_row(
    row: Option<&rusqlite::Row<'_>>,
    entry: &SourceEntry,
    metadata_bytes: usize,
) -> Result<(), RepairError> {
    let ordinal = entry.ordinal as u64;
    let mismatch = RepairError::ArchiveMismatch { ordinal };
    let row = row.ok_or(mismatch)?;
    if row.get::<_, Vec<u8>>(0).map_err(sql_error)? != key(ordinal)
        || row.get::<_, Vec<u8>>(1).map_err(sql_error)?
            != key(entry.reference.message)
        || !row.get::<_, bool>(4).map_err(sql_error)?
    {
        return Err(RepairError::ArchiveMismatch { ordinal });
    }
    if row.get::<_, usize>(3).map_err(sql_error)? > metadata_bytes {
        return Err(HistoryError::BudgetExceeded.into());
    }
    let bytes: Vec<u8> = row.get(2).map_err(sql_error)?;
    let saved: SourceRef = serde_json::from_slice(&bytes)
        .map_err(|_| HistoryError::StorageCorrupt)?;
    if saved != entry.reference {
        return Err(RepairError::ArchiveMismatch { ordinal });
    }
    Ok(())
}
