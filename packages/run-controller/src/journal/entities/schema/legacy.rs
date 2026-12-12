//! 活动索引从现有已提交实体派生，与格式版本一起发布。
use super::{corruption, create_active, fields, io};
use crate::{Result, Snapshot};
use rusqlite::Transaction;

pub(super) fn upgrade(transaction: &Transaction<'_>) -> Result<Snapshot> {
    // 兼容启动仍读取完整实体。复用该次读取，失败时保持旧格式。
    let snapshot = fields::restore(transaction).map_err(corruption)?;
    create_active(transaction)?;
    super::super::store::active::update(transaction, &snapshot)?;
    transaction
        .execute("UPDATE entity_schema SET version=3 WHERE singleton=1", [])
        .map_err(io)?;
    Ok(snapshot)
}
