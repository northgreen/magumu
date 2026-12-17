use super::{
    schema,
    store::{Reader, SESSION_MESSAGES},
};
use crate::journal::{
    Journal, backend,
    history::{
        HistoryStore,
        snapshot::repair::{RepairError, RepairEvidence, restore_interior_gap},
    },
};
use crate::{Id, Result, SourceRef};
use magumu_session_api::{
    ProjectIdentity, SourceEntry,
    history::{CommitReceipt, HistoryScope},
};
use rusqlite::Transaction;
use std::path::Path;

impl Journal {
    /// Repairs one missing interior archive entry in an existing journal.
    ///
    /// Pass the journal's JSONL source path and the exact recorded source
    /// reference. The journal writer must be stopped. The receipt identifies
    /// the new History waterline at which the repaired message becomes visible.
    ///
    /// # Errors
    ///
    /// Refuses an active writer, missing database, or incomplete or conflicting
    /// proof of the source and its original archive commit.
    pub fn repair_archive_gap(
        path: &Path,
        ordinal: usize,
        source: &SourceRef,
    ) -> Result<CommitReceipt> {
        let database = backend::database_path(path)?;
        if database
            .to_str()
            .is_some_and(|path| path.starts_with("file:"))
        {
            return Err(repair_io("expected a concrete checkpoint path"));
        }
        if !std::fs::symlink_metadata(&database)?.file_type().is_file() {
            return Err(repair_io(
                "checkpoint database must be a regular file",
            ));
        }
        let _lock = backend::acquire_lock(path)?;
        let mut history = HistoryStore::open_for_repair(
            &database,
            schema::HISTORY_CHUNK_BYTES,
            schema::HISTORY_METADATA_BYTES,
        )
        .map_err(repair_io)?;
        restore_interior_gap(&mut history, ordinal, source, |tx, scope, gap| {
            read_evidence(tx, scope, gap, source)
        })
        .map_err(|error| repair_io(format!("{error:?}")))
    }
}

fn read_evidence(
    tx: &Transaction<'_>,
    scope: &HistoryScope,
    ordinal: usize,
    source: &SourceRef,
) -> std::result::Result<RepairEvidence, RepairError> {
    schema::validate_repair_root(tx).map_err(entity_evidence)?;
    let reader = Reader(tx);
    let owner = scope.session.to_string();
    let sources = read_sources(&reader, &owner, ordinal, source)?;
    let message = reader
        .value(SESSION_MESSAGES, &owner, &format!("{ordinal:020}"))
        .map_err(entity_evidence)?;
    Ok(RepairEvidence {
        sources,
        message,
        deleted: false,
    })
}

fn read_sources(
    reader: &Reader<'_>,
    owner: &str,
    ordinal: usize,
    source: &SourceRef,
) -> std::result::Result<Vec<SourceEntry>, RepairError> {
    let id: Id = reader
        .value("sessions", "", owner)
        .map_err(entity_evidence)?;
    let project: ProjectIdentity = reader
        .value("recovery", owner, "project")
        .map_err(entity_evidence)?;
    if id != source.session || project != source.project {
        return Err(RepairError::SourceMismatch);
    }
    let sources: Vec<SourceEntry> = reader
        .list("recovery.sources", owner)
        .map_err(entity_evidence)?;
    if ordinal == 0 || ordinal >= sources.len().saturating_sub(1) {
        return Err(RepairError::NotInterior);
    }
    if &sources[ordinal].reference != source {
        return Err(RepairError::SourceMismatch);
    }
    let deleted: Vec<Id> = reader
        .list("recovery.deleted_sources", owner)
        .map_err(entity_evidence)?;
    if deleted.contains(&source.message) {
        return Err(RepairError::Deleted);
    }
    verify_message_keys(reader, owner, sources.len())?;
    Ok(sources)
}

fn verify_message_keys(
    reader: &Reader<'_>,
    owner: &str,
    source_count: usize,
) -> std::result::Result<(), RepairError> {
    let mut count = 0;
    reader
        .each(SESSION_MESSAGES, owner, |key| {
            if key != format!("{count:020}") {
                return Err(super::io(
                    "non-contiguous entity message ordinals",
                ));
            }
            count += 1;
            Ok(())
        })
        .map_err(entity_evidence)?;
    if count != source_count {
        return Err(RepairError::SourceMismatch);
    }
    Ok(())
}

fn entity_evidence(error: crate::Error) -> RepairError {
    RepairError::EntityEvidence(error.to_string())
}

fn repair_io(error: impl std::fmt::Display) -> crate::Error {
    crate::Error::Io(format!("offline archive repair: {error}"))
}
