//! Journal owner 独占的同步增量历史库。
//!
//! 调用方在后台受管 owner 中执行操作，并在每次读取和删除前检查实时授权。
//! TODO：增加原文修订；当前支持追加和保留版本的逻辑删除。
mod chunks;
mod presentation;
mod query;
pub(crate) use query::MetadataKey;
pub(in crate::journal) mod schema;
pub(in crate::journal) mod snapshot;
#[cfg(test)]
mod write;

#[cfg(test)]
mod performance;
#[cfg(test)]
mod tests;

use magumu_session_api::history::*;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::path::Path;

/// 单个后台 Journal owner 持有的 SQLite 连接。
pub(crate) struct HistoryStore {
    pub(super) connection: Connection,
    pub(super) chunk_bytes: usize,
    pub(super) metadata_bytes: usize,
    identity: Vec<u8>,
}

impl HistoryStore {
    /// 打开或创建独立历史库，所有容量均由调用者提供。
    pub(crate) fn open(
        path: &Path,
        chunk_bytes: usize,
        metadata_bytes: usize,
        cache_kib: usize,
    ) -> HistoryResult<Self> {
        if chunk_bytes < 4 || metadata_bytes == 0 || cache_kib == 0 {
            return Err(HistoryError::InvalidBudget);
        }
        if [chunk_bytes, metadata_bytes, cache_kib]
            .iter()
            .any(|value| i32::try_from(*value).is_err())
        {
            return Err(HistoryError::InvalidBudget);
        }
        if path.to_str().is_some_and(|name| name.starts_with("file:")) {
            return Err(HistoryError::InvalidBudget);
        }
        #[cfg(unix)]
        if !path.as_os_str().is_empty() && path != Path::new(":memory:") {
            use std::os::unix::fs::OpenOptionsExt;
            // 先以私有权限创建数据库，SQLite的WAL/SHM沿用主库权限。
            // 已有文件继续由SQLite检查，保留其原有权限。
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(HistoryError::Io(error.to_string())),
            }
        }
        let connection = Connection::open(path).map_err(sql_error)?;
        let identity = schema::initialize(&connection, cache_kib)?;
        Ok(Self {
            connection,
            chunk_bytes,
            metadata_bytes,
            identity,
        })
    }

    /// 按事务身份查找已持久确认的结果，用于恢复未知提交。
    #[cfg(test)]
    pub(crate) fn receipt(
        &self,
        txid: &str,
    ) -> HistoryResult<Option<CommitReceipt>> {
        if txid.len() > self.metadata_bytes {
            return Err(HistoryError::BudgetExceeded);
        }
        self.connection
            .query_row(
                "SELECT seq, CASE WHEN length(CAST(project AS BLOB))<=?2
                   THEN project ELSE '' END, session,
                   length(CAST(project AS BLOB))
                 FROM commits WHERE txid=?1",
                params![txid, self.metadata_bytes],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, usize>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(sql_error)?
            .map(|(seq, project, session, size)| {
                if size > self.metadata_bytes {
                    return Err(HistoryError::BudgetExceeded);
                }
                Ok(CommitReceipt {
                    txid: txid.to_owned(),
                    scope: HistoryScope {
                        project,
                        session: decode(&session)?,
                    },
                    durable_waterline: sequence(seq)?,
                })
            })
            .transpose()
    }

    /// 仅从已确认且作用域相同的真实提交签发冻结视图。
    #[cfg(test)]
    pub(crate) fn freeze(
        &self,
        receipt: &CommitReceipt,
    ) -> HistoryResult<FrozenView> {
        let actual = self.receipt(&receipt.txid)?;
        if actual.as_ref() != Some(receipt) {
            return Err(HistoryError::NotDurable);
        }
        let mut view = FrozenView {
            scope: receipt.scope.clone(),
            durable_waterline: receipt.durable_waterline,
            binding: vec![],
        };
        view.binding = self.binding(&view);
        Ok(view)
    }

    /// 从会话最后确认的原文变化取得读取视图。
    pub(crate) fn latest(
        &self,
        scope: &HistoryScope,
    ) -> HistoryResult<FrozenView> {
        if scope.project.len() > self.metadata_bytes {
            return Err(HistoryError::BudgetExceeded);
        }
        let sequence = self
            .connection
            .query_row(
                "SELECT seq FROM commits WHERE project=?1 AND session=?2
             ORDER BY seq DESC LIMIT 1",
                params![scope.project, key(scope.session)],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or(HistoryError::MissingSource)?;
        let mut view = FrozenView {
            scope: scope.clone(),
            durable_waterline: self::sequence(sequence)?,
            binding: vec![],
        };
        view.binding = self.binding(&view);
        Ok(view)
    }

    fn binding(&self, view: &FrozenView) -> Vec<u8> {
        let mut hash = Sha256::new();
        hash.update(&self.identity);
        hash.update(key(view.scope.project.len() as u64));
        hash.update(view.scope.project.as_bytes());
        hash.update(key(view.scope.session));
        hash.update(key(view.durable_waterline));
        hash.finalize().to_vec()
    }

    fn check_view(&self, view: &FrozenView) -> HistoryResult<i64> {
        let seq = i64::try_from(view.durable_waterline)
            .map_err(|_| HistoryError::NotDurable)?;
        let exists: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM commits
             WHERE seq=?1 AND project=?2 AND session=?3)",
                params![seq, view.scope.project, key(view.scope.session)],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !exists {
            return Err(HistoryError::NotDurable);
        }
        if self.binding(view) != view.binding {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(seq)
    }
}

fn key(value: u64) -> [u8; 8] {
    value.to_be_bytes()
}

fn decode(value: &[u8]) -> HistoryResult<u64> {
    let bytes = value.try_into().map_err(|_| HistoryError::StorageCorrupt)?;
    Ok(u64::from_be_bytes(bytes))
}

fn sequence(value: i64) -> HistoryResult<u64> {
    u64::try_from(value).map_err(|_| HistoryError::StorageCorrupt)
}

fn sql_error(error: rusqlite::Error) -> HistoryError {
    let rusqlite::Error::SqliteFailure(code, _) = &error else {
        return HistoryError::StorageCorrupt;
    };
    match code.code {
        ErrorCode::DiskFull => HistoryError::StorageFull,
        ErrorCode::ReadOnly => HistoryError::StorageReadOnly,
        ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
            HistoryError::StorageCorrupt
        }
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
            HistoryError::Busy
        }
        ErrorCode::ConstraintViolation => HistoryError::Conflict,
        _ => HistoryError::Io(error.to_string()),
    }
}
