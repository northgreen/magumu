//! 检查点内新增来源的原子归档；旧正文留在同一数据库。
use super::*;
use crate::{Id, Message, Session, Snapshot, SourceRef};
use std::collections::BTreeMap;

pub(in crate::journal) mod structure;

#[allow(dead_code, reason = "explicit archive repair awaits an owner entry")]
pub(in crate::journal) mod repair;

/// 与实体检查点共用事务，只渲染尚未归档的原文。
pub(in crate::journal) fn synchronize(
    connection: &Connection,
    snapshot: &Snapshot,
    chunk_bytes: usize,
    metadata_bytes: usize,
) -> HistoryResult<()> {
    synchronize_with_message_bases(
        connection,
        snapshot,
        None,
        chunk_bytes,
        metadata_bytes,
    )
}

pub(in crate::journal) fn synchronize_incremental(
    connection: &rusqlite::Transaction<'_>,
    snapshot: &Snapshot,
    message_bases: &BTreeMap<Id, usize>,
    chunk_bytes: usize,
    metadata_bytes: usize,
) -> HistoryResult<()> {
    synchronize_with_message_bases(
        connection,
        snapshot,
        Some(message_bases),
        chunk_bytes,
        metadata_bytes,
    )
}

fn synchronize_with_message_bases(
    connection: &Connection,
    snapshot: &Snapshot,
    message_bases: Option<&BTreeMap<Id, usize>>,
    chunk_bytes: usize,
    metadata_bytes: usize,
) -> HistoryResult<()> {
    for (id, session) in &snapshot.sessions {
        let base = message_bases
            .map(|bases| bases.get(id).copied().unwrap_or_default());
        archive_new_sources(
            connection,
            session,
            base,
            chunk_bytes,
            metadata_bytes,
        )?;
        archive_tombstones(connection, session)?;
    }
    Ok(())
}

fn archive_start(
    connection: &Connection,
    session: &Session,
) -> HistoryResult<usize> {
    let previous: Option<Vec<u8>> = connection
        .query_row(
            "SELECT ordinal FROM messages WHERE project=?1 AND session=?2
             ORDER BY ordinal DESC LIMIT 1",
            params![session.recovery.project.id, key(session.id)],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let Some(previous) = previous else {
        return Ok(0);
    };
    usize::try_from(decode(&previous)?)
        .ok()
        .and_then(|ordinal| ordinal.checked_add(1))
        .ok_or(HistoryError::Conflict)
}

fn archive_new_sources(
    connection: &Connection,
    session: &Session,
    base: Option<usize>,
    chunk_bytes: usize,
    metadata_bytes: usize,
) -> HistoryResult<()> {
    let start = archive_start(connection, session)?;
    let sources = &session.recovery.sources;
    if base.is_some_and(|base| start != base.min(sources.len())) {
        return Err(HistoryError::Conflict);
    }
    let project = &session.recovery.project.id;
    for (index, entry) in sources.iter().enumerate().skip(start) {
        let source = &entry.reference;
        if source.project.id != *project
            || source.session != session.id
            || (base.is_some() && entry.ordinal != index)
        {
            return Err(HistoryError::Conflict);
        }
        let index = entry
            .ordinal
            .checked_sub(base.unwrap_or_default())
            .ok_or(HistoryError::Conflict)?;
        let message = session
            .messages
            .get(index)
            .ok_or(HistoryError::MissingSource)?;
        let ordinal =
            u64::try_from(entry.ordinal).map_err(|_| HistoryError::Conflict)?;
        archive(
            connection,
            source,
            ordinal,
            message,
            chunk_bytes,
            metadata_bytes,
            b"append",
        )?;
    }
    Ok(())
}

fn archive_tombstones(
    connection: &Connection,
    session: &Session,
) -> HistoryResult<()> {
    let project = &session.recovery.project.id;
    for message in &session.recovery.deleted_sources {
        if connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tombstones
                 WHERE project=?1 AND session=?2 AND message=?3)",
                params![project, key(session.id), key(*message)],
                |row| row.get::<_, bool>(0),
            )
            .map_err(sql_error)?
        {
            continue;
        }
        let entry = session
            .recovery
            .sources
            .binary_search_by_key(message, |entry| entry.reference.message)
            .map_err(|_| HistoryError::MissingSource)?;
        let source = &session.recovery.sources[entry].reference;
        let receipt = register(connection, b"delete", source, None)?;
        connection
            .execute(
                "INSERT INTO tombstones VALUES(?1,?2,?3,?4,?5)",
                params![
                    project,
                    key(session.id),
                    key(*message),
                    key(2),
                    receipt.durable_waterline
                ],
            )
            .map_err(sql_error)?;
    }
    Ok(())
}

fn archive(
    connection: &Connection,
    source: &SourceRef,
    ordinal: u64,
    message: &Message,
    chunk_bytes: usize,
    metadata_bytes: usize,
    operation: &[u8],
) -> HistoryResult<CommitReceipt> {
    if source.digest != magumu_context::digest(std::slice::from_ref(message)) {
        return Err(HistoryError::Conflict);
    }
    let encoded = presentation::encode(source, message, metadata_bytes)?;
    let structure = structure::encode(source, message, metadata_bytes)?;
    let receipt = register(connection, operation, source, Some(message))?;
    chunks::bounded_json(
        &MessageMetadata {
            presentation: Some(
                magumu_session_api::history::HistoryPresentation::from_message(
                    message,
                ),
            ),
            source: source.clone(),
            ordinal,
            entity_version: 1,
            created_at: receipt.durable_waterline,
        },
        metadata_bytes,
    )?;
    let inserted = connection
        .execute(
            "INSERT INTO messages
                (project,session,message,ordinal,version,created,source,
                 structure)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                source.project.id,
                key(source.session),
                key(source.message),
                key(ordinal),
                key(1),
                receipt.durable_waterline,
                encoded,
                structure,
            ],
        )
        .map_err(sql_error)?;
    if inserted != 1 {
        return Err(HistoryError::Conflict);
    }
    chunks::persist(connection, source, message, chunk_bytes)?;
    Ok(receipt)
}

fn checkpoint_identity(
    operation: &[u8],
    source: &SourceRef,
    message: Option<&Message>,
) -> HistoryResult<(String, Vec<u8>)> {
    let mut hash = chunks::HashWriter(Sha256::new());
    hash.0.update(operation);
    serde_json::to_writer(&mut hash, source)
        .map_err(|error| HistoryError::Io(error.to_string()))?;
    if let Some(message) = message {
        serde_json::to_writer(&mut hash, message)
            .map_err(|error| HistoryError::Io(error.to_string()))?;
    }
    let fingerprint = hash.0.finalize().to_vec();
    let txid = format!(
        "checkpoint-source-{}",
        fingerprint
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    Ok((txid, fingerprint))
}

fn register(
    connection: &Connection,
    operation: &[u8],
    source: &SourceRef,
    message: Option<&Message>,
) -> HistoryResult<CommitReceipt> {
    let (txid, fingerprint) = checkpoint_identity(operation, source, message)?;
    let inserted = connection
        .execute(
            "INSERT INTO commits(txid,fingerprint,project,session)
         VALUES(?1,?2,?3,?4)",
            params![txid, fingerprint, source.project.id, key(source.session)],
        )
        .map_err(sql_error)?;
    if inserted != 1 {
        return Err(HistoryError::Conflict);
    }
    Ok(CommitReceipt {
        txid,
        scope: HistoryScope {
            project: source.project.id.clone(),
            session: source.session,
        },
        durable_waterline: sequence(connection.last_insert_rowid())?,
    })
}
