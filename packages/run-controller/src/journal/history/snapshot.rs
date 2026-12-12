//! 检查点内新增来源的原子归档；旧正文留在同一数据库。
use super::*;
use crate::{Message, Snapshot, SourceRef};

/// 与实体检查点共用事务，只渲染尚未归档的原文。
pub(in crate::journal) fn synchronize(
    connection: &Connection,
    snapshot: &Snapshot,
    chunk_bytes: usize,
    metadata_bytes: usize,
) -> HistoryResult<()> {
    for session in snapshot.sessions.values() {
        let project = &session.recovery.project.id;
        let previous: Option<Vec<u8>> = connection
            .query_row(
                "SELECT ordinal FROM messages WHERE project=?1 AND session=?2
             ORDER BY ordinal DESC LIMIT 1",
                params![project, key(session.id)],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let start = previous
            .as_deref()
            .map(decode)
            .transpose()?
            .map(|ordinal| ordinal.checked_add(1).ok_or(HistoryError::Conflict))
            .transpose()?
            .unwrap_or(0);
        let start =
            usize::try_from(start).map_err(|_| HistoryError::Conflict)?;
        for entry in session.recovery.sources.iter().skip(start) {
            let source = &entry.reference;
            if source.project.id != *project || source.session != session.id {
                return Err(HistoryError::Conflict);
            }
            let message = session
                .messages
                .get(entry.ordinal)
                .ok_or(HistoryError::MissingSource)?;
            if source.digest
                != magumu_context::digest(std::slice::from_ref(message))
            {
                return Err(HistoryError::Conflict);
            }
            let ordinal = u64::try_from(entry.ordinal)
                .map_err(|_| HistoryError::Conflict)?;
            archive(
                connection,
                source,
                ordinal,
                message,
                chunk_bytes,
                metadata_bytes,
            )?;
        }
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
) -> HistoryResult<()> {
    let encoded =
        presentation::encode(source, message, metadata_bytes)?;
    let receipt = register(connection, b"append", source, Some(message))?;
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
    connection
        .execute(
            "INSERT INTO messages VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                source.project.id,
                key(source.session),
                key(source.message),
                key(ordinal),
                key(1),
                receipt.durable_waterline,
                encoded
            ],
        )
        .map_err(sql_error)?;
    chunks::persist(connection, source, message, chunk_bytes)
}

fn register(
    connection: &Connection,
    operation: &[u8],
    source: &SourceRef,
    message: Option<&Message>,
) -> HistoryResult<CommitReceipt> {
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
    connection
        .execute(
            "INSERT INTO commits(txid,fingerprint,project,session)
         VALUES(?1,?2,?3,?4)",
            params![txid, fingerprint, source.project.id, key(source.session)],
        )
        .map_err(sql_error)?;
    Ok(CommitReceipt {
        txid,
        scope: HistoryScope {
            project: source.project.id.clone(),
            session: source.session,
        },
        durable_waterline: sequence(connection.last_insert_rowid())?,
    })
}
