use super::*;
use magumu_session_api::{Message, SourceRef};
use rusqlite::TransactionBehavior;

impl HistoryStore {
    /// 原子保存借用消息的完整编码、正文与来源；同 txid 内容相同可重试。
    pub(crate) fn append(
        &mut self,
        txid: &str,
        source: &SourceRef,
        ordinal: u64,
        entity_version: u64,
        message: &Message,
    ) -> HistoryResult<CommitReceipt> {
        if entity_version == 0 {
            return Err(HistoryError::Conflict);
        }
        let encoded = chunks::bounded_json(source, self.metadata_bytes)?;
        let fingerprint = fingerprint(
            b"append",
            &encoded,
            ordinal,
            entity_version,
            Some(message),
        )?;
        if let Some(receipt) = self.retry(txid, &fingerprint)? {
            return Ok(receipt);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let previous: Option<Vec<u8>> = transaction
            .query_row(
                "SELECT ordinal FROM messages WHERE project=?1 AND session=?2
             ORDER BY ordinal DESC LIMIT 1",
                params![source.project.id, key(source.session)],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        if previous
            .map(|value| decode(&value))
            .transpose()?
            .is_some_and(|previous| ordinal <= previous)
        {
            return Err(HistoryError::Conflict);
        }
        let receipt = commit(&transaction, txid, source, &fingerprint)?;
        // 将实际返回目录编码也纳入写入时的单项预算检查。
        chunks::bounded_json(
            &MessageMetadata {
                presentation: Some(
                    magumu_session_api::history::HistoryPresentation
                        ::from_message(message),
                ),
                source: source.clone(),
                ordinal,
                entity_version,
                created_at: receipt.durable_waterline,
            },
            self.metadata_bytes,
        )?;
        transaction
            .execute(
                "INSERT INTO messages
                    (project,session,message,ordinal,version,created,source)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    source.project.id,
                    key(source.session),
                    key(source.message),
                    key(ordinal),
                    key(entity_version),
                    receipt.durable_waterline,
                    presented_source(source, message, self.metadata_bytes)?,
                ],
            )
            .map_err(sql_error)?;
        chunks::persist(&transaction, source, message, self.chunk_bytes)?;
        transaction.commit().map_err(sql_error)?;
        Ok(receipt)
    }

    /// 保留原文及删除版本；实时删除授权由受管 owner 复核。
    pub(crate) fn tombstone(
        &mut self,
        txid: &str,
        source: &SourceRef,
        expected_version: u64,
    ) -> HistoryResult<CommitReceipt> {
        let encoded = chunks::bounded_json(source, self.metadata_bytes)?;
        let fingerprint =
            fingerprint(b"delete", &encoded, 0, expected_version, None)?;
        if let Some(receipt) = self.retry(txid, &fingerprint)? {
            return Ok(receipt);
        }
        let next_version = expected_version
            .checked_add(1)
            .ok_or(HistoryError::Conflict)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let old: Option<(Vec<u8>, Vec<u8>)> = transaction
            .query_row(
                "SELECT version, substr(source,1,?4) FROM messages
             WHERE project=?1 AND session=?2 AND message=?3
               AND length(source)<=?4",
                params![
                    source.project.id,
                    key(source.session),
                    key(source.message),
                    self.metadata_bytes
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        let Some((version, saved_source)) = old else {
            return Err(HistoryError::MissingSource);
        };
        // 目录条目附带展示头，身份校验只比较来源部分。
        let saved = chunks::bounded_json(
            &serde_json::from_slice::<SourceRef>(&saved_source)
                .map_err(|_| HistoryError::StorageCorrupt)?,
            self.metadata_bytes,
        )?;
        if decode(&version)? != expected_version || saved != encoded {
            return Err(HistoryError::Conflict);
        }
        let receipt = commit(&transaction, txid, source, &fingerprint)?;
        transaction
            .execute(
                "INSERT INTO tombstones VALUES(?1,?2,?3,?4,?5)",
                params![
                    source.project.id,
                    key(source.session),
                    key(source.message),
                    key(next_version),
                    receipt.durable_waterline
                ],
            )
            .map_err(sql_error)?;
        transaction.commit().map_err(sql_error)?;
        Ok(receipt)
    }

    fn retry(
        &self,
        txid: &str,
        fingerprint: &[u8],
    ) -> HistoryResult<Option<CommitReceipt>> {
        if txid.is_empty() || txid.len() > self.metadata_bytes {
            return Err(HistoryError::BudgetExceeded);
        }
        let saved: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT fingerprint FROM commits WHERE txid=?1",
                [txid],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        match saved {
            Some(saved) if saved != fingerprint => Err(HistoryError::Conflict),
            Some(_) => self.receipt(txid),
            None => Ok(None),
        }
    }
}

use super::presentation::encode as presented_source;

fn fingerprint(
    operation: &[u8],
    source: &[u8],
    ordinal: u64,
    version: u64,
    message: Option<&Message>,
) -> HistoryResult<Vec<u8>> {
    let mut writer = chunks::HashWriter(Sha256::new());
    writer.0.update(operation);
    writer.0.update(key(source.len() as u64));
    writer.0.update(source);
    writer.0.update(key(ordinal));
    writer.0.update(key(version));
    if let Some(message) = message {
        serde_json::to_writer(&mut writer, message)
            .map_err(|error| HistoryError::Io(error.to_string()))?;
    }
    Ok(writer.0.finalize().to_vec())
}

fn commit(
    connection: &Connection,
    txid: &str,
    source: &SourceRef,
    fingerprint: &[u8],
) -> HistoryResult<CommitReceipt> {
    connection
        .execute(
            "INSERT INTO commits(txid,fingerprint,project,session)
         VALUES(?1,?2,?3,?4)",
            params![txid, fingerprint, source.project.id, key(source.session)],
        )
        .map_err(sql_error)?;
    Ok(CommitReceipt {
        txid: txid.to_owned(),
        scope: HistoryScope {
            project: source.project.id.clone(),
            session: source.session,
        },
        durable_waterline: sequence(connection.last_insert_rowid())?,
    })
}
