//! 固定实体根的查询及位置签发，始终借用原 SQLite owner。
mod active;
mod body;
mod pages;
mod run_export;
#[cfg(test)]
mod tests;

use super::super::history::HistoryStore;
use super::EntityJournal;
use magumu_session_api::{entity_query::*, history::*};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub(super) struct Query<'a>(&'a HistoryStore);

impl EntityJournal {
    /// 当前根的活动查询；根推进时须重取 view 后从首页读取。
    pub(in crate::journal) fn active(
        &self,
        view: &EntityView,
        kind: ActiveKind,
        cursor: Option<&ActiveCursor>,
        budget: PageBudget,
    ) -> HistoryResult<ActivePage> {
        Query(self.history()).active(view, kind, cursor, budget)
    }

    /// 取得已确认实体根的固定读取视图。
    pub(in crate::journal) fn entity_view(&self) -> HistoryResult<EntityView> {
        Query(self.history()).latest()
    }

    /// 在固定根中按类别和所有者键集分页。
    pub(in crate::journal) fn entity_directory(
        &self,
        view: &EntityView,
        namespace: &str,
        owner: &str,
        cursor: Option<&EntityDirectoryCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityDirectoryPage> {
        Query(self.history()).directory(view, namespace, owner, cursor, budget)
    }

    /// 按当前块内字节范围读取固定版本正文。
    pub(in crate::journal) fn entity_read(
        &self,
        view: &EntityView,
        key: &EntityKey,
        cursor: Option<&EntityBodyCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityBodyPage> {
        Query(self.history()).read(view, key, cursor, budget)
    }

    /// 返回已确认下界之后、固定根以内的有序变更。
    pub(in crate::journal) fn entity_changes(
        &self,
        view: &EntityView,
        after_generation: u64,
        cursor: Option<&EntityChangeCursor>,
        budget: PageBudget,
    ) -> HistoryResult<EntityChangePage> {
        Query(self.history()).changes(view, after_generation, cursor, budget)
    }
}

impl Query<'_> {
    fn latest(&self) -> HistoryResult<EntityView> {
        let generation: u64 = self
            .0
            .connection
            .query_row(
                "SELECT generation FROM entity_head WHERE singleton=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?
            .ok_or(HistoryError::NotDurable)?;
        self.root(generation)
    }

    fn root(&self, generation: u64) -> HistoryResult<EntityView> {
        let generation_sql =
            i64::try_from(generation).map_err(|_| HistoryError::NotDurable)?;
        let (seq, next): (Vec<u8>, Vec<u8>) = self
            .0
            .connection
            .query_row(
                "SELECT seq,next_id FROM root_versions WHERE generation=?1",
                [generation_sql],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?
            .ok_or(HistoryError::NotDurable)?;
        let mut view = EntityView {
            generation,
            sequence: number(&seq)?,
            next_id: number(&next)?,
            binding: vec![],
        };
        view.binding = self.sign("entity-view", &view)?;
        Ok(view)
    }

    fn check(&self, view: &EntityView) -> HistoryResult<()> {
        if self.root(view.generation)? != *view {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(())
    }

    fn sign<T: Serialize>(
        &self,
        domain: &str,
        value: &T,
    ) -> HistoryResult<Vec<u8>> {
        let identity: Vec<u8> = self
            .0
            .connection
            .query_row("SELECT identity FROM history_identity", [], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        if identity.len() != 32 {
            return Err(HistoryError::StorageCorrupt);
        }
        let mut hash = Sha256::new();
        hash.update(identity);
        hash.update(domain.as_bytes());
        // 使用流式编码，游标签发也避免复制大型查询键。
        serde_json::to_writer(HashWriter(&mut hash), value)
            .map_err(|_| HistoryError::StorageCorrupt)?;
        Ok(hash.finalize().to_vec())
    }
}

struct HashWriter<'a>(&'a mut Sha256);
impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn number(bytes: &[u8]) -> HistoryResult<u64> {
    Ok(u64::from_be_bytes(
        bytes.try_into().map_err(|_| HistoryError::StorageCorrupt)?,
    ))
}

pub(super) fn sql(error: rusqlite::Error) -> HistoryError {
    use rusqlite::ErrorCode;
    match &error {
        rusqlite::Error::SqliteFailure(code, _) => match code.code {
            ErrorCode::DiskFull => HistoryError::StorageFull,
            ErrorCode::ReadOnly => HistoryError::StorageReadOnly,
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                HistoryError::Busy
            }
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                HistoryError::StorageCorrupt
            }
            _ => HistoryError::Io(error.to_string()),
        },
        _ => HistoryError::StorageCorrupt,
    }
}

pub(super) fn budget(budget: PageBudget) -> HistoryResult<()> {
    if budget.items == 0
        || budget.bytes == 0
        || i32::try_from(budget.items).is_err()
        || i32::try_from(budget.bytes).is_err()
    {
        return Err(HistoryError::InvalidBudget);
    }
    Ok(())
}

/// 实际编码计数；超过本页剩余预算时立即停止。
pub(super) fn encoded_size(
    value: &impl Serialize,
    maximum: usize,
) -> HistoryResult<usize> {
    struct Counter {
        size: usize,
        maximum: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.maximum - self.size {
                return Err(std::io::Error::other("metadata budget exceeded"));
            }
            self.size += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { size: 0, maximum };
    serde_json::to_writer(&mut counter, value)
        .map_err(|_| HistoryError::BudgetExceeded)?;
    Ok(counter.size)
}
