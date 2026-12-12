//! 当前实体的增量检查点临时适配。
//!
//! Journal owner 提供已有独占锁，以及经过
//! `btw_persistence::persistent` 投影的借用快照。本库同时略过调度等待、
//! 工具选择及组件诊断。open 当前仍恢复完整 Snapshot；后续分页消费者
//! 接替这层全集适配。原文与实体共享一个 HistoryStore 连接。
mod codec;
mod fields;
mod query;
mod schema;
mod store;
#[cfg(test)]
mod tests;
mod version;

use super::history::HistoryStore;
use crate::{Result, Snapshot};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
pub(super) use store::EntitySink;

/// 受管 Journal writer 独占的同步实体存储。
pub(super) struct EntityJournal {
    history: HistoryStore,
}

impl EntityJournal {
    /// 打开 owner 指定的 SQLite 文件并恢复当前实体根。
    pub(super) fn open(path: &Path) -> Result<(Self, Snapshot)> {
        let history = schema::open(path)?;
        let snapshot = fields::restore(&history.connection)?;
        Ok((Self { history }, snapshot))
    }

    /// 只读重建磁盘根，保持库配置和运行恢复状态原样。
    pub(super) fn read_snapshot(path: &Path) -> Result<Snapshot> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(io)?;
        let transaction = connection.unchecked_transaction().map_err(io)?;
        let root: u32 = transaction
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(io)?;
        let version: u32 = transaction
            .query_row(
                "SELECT version FROM entity_schema WHERE singleton=1",
                [],
                |row| row.get(0),
            )
            .map_err(io)?;
        if root != 1 || version != 2 {
            return Err(io(format!(
                "unsupported root versions history={root}, entities={version}"
            )));
        }
        let snapshot = fields::restore(&transaction)?;
        transaction.commit().map_err(io)?;
        Ok(snapshot)
    }

    /// 借用唯一连接，供 owner 查询或联合原文和实体事务。
    pub(super) fn connection(&self) -> &Connection {
        &self.history.connection
    }

    /// 独占借用唯一连接，供 owner 创建联合提交事务。
    #[cfg(test)]
    pub(super) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.history.connection
    }

    /// 重建当前连接的实体根，供 owner 在迁移完成后核验。
    pub(super) fn restore(&self) -> Result<Snapshot> {
        fields::restore(&self.history.connection)
    }

    /// parser 在记录尾返回序号和 ID 高水位，由本方法完成原子提交。
    pub(super) fn import_record(
        &mut self,
        emit: impl FnOnce(&mut EntitySink<'_>) -> Result<Option<(u64, u64)>>,
    ) -> Result<bool> {
        let transaction = self.history.connection.transaction().map_err(io)?;
        let mut sink = EntitySink::new(&transaction)?;
        let Some((sequence, next_id)) = emit(&mut sink)? else {
            return Ok(false);
        };
        sink.finish(sequence, next_id)?;
        // TODO：分页恢复接入后用逐实体流式类型检查替代全集兼容校验。
        // 当前逐行确认类型，完整坏行不得被后续有效快照覆盖。
        drop(fields::restore(&transaction)?);
        transaction.commit().map_err(io)?;
        Ok(true)
    }

    /// 原子更新已投影快照的当前成员及已变化字段。
    pub(super) fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        let transaction = self.history.connection.transaction().map_err(io)?;
        Self::append_in(&transaction, snapshot)?;
        transaction.commit().map_err(io)
    }

    /// 生产检查点联合提交原文归档与当前实体，回执覆盖同一事务。
    pub(super) fn commit(&mut self, snapshot: &Snapshot) -> Result<()> {
        let chunk_bytes = self.history.chunk_bytes;
        let metadata_bytes = self.history.metadata_bytes;
        let transaction = self.history.connection.transaction().map_err(io)?;
        super::history::snapshot::synchronize(
            &transaction,
            snapshot,
            chunk_bytes,
            metadata_bytes,
        )
        .map_err(io)?;
        Self::append_in(&transaction, snapshot)?;
        transaction.commit().map_err(io)
    }

    /// 历史读取沿Journal稳定owner转交，共用原连接及数据库身份。
    pub(super) fn history(&self) -> &HistoryStore {
        &self.history
    }

    /// 临时库发布前清除历史瞬态实体版本。
    pub(super) fn clean_versions(&self) -> Result<()> {
        version::clean(&self.history.connection)
    }

    /// 在 owner 已创建的同连接事务内写入实体，提交责任由 owner 持有。
    pub(super) fn append_in(
        transaction: &rusqlite::Transaction<'_>,
        snapshot: &Snapshot,
    ) -> Result<()> {
        let mut writer = store::Writer::new(transaction)?;
        fields::write(&mut writer, snapshot)?;
        writer.finish(snapshot.sequence, snapshot.next_id)
    }
}

// TODO：Journal 公开错误合同升级后，将存储错误桥接到 HistoryError。
fn io(error: impl std::fmt::Display) -> crate::Error {
    crate::Error::Io(format!("entity checkpoint: {error}"))
}
