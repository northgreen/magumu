//! 活动索引从现有已提交实体派生，与格式版本一起发布。
use super::{Version, corruption, create_active, fields, io, run_locator};
use crate::{Result, Snapshot};
use rusqlite::Transaction;

pub(super) fn upgrade(
    transaction: &Transaction<'_>,
    previous: Version,
) -> Result<Snapshot> {
    // 兼容启动仍读取完整实体。复用该次读取，失败时保持旧格式。
    let snapshot = fields::restore(transaction).map_err(corruption)?;
    if previous == Version::Legacy {
        create_active(transaction)?;
        super::super::store::active::update(transaction, &snapshot)?;
    }
    run_locator::create(transaction)?;
    run_locator::populate(transaction, &snapshot)?;
    transaction
        .execute("UPDATE entity_schema SET version=4 WHERE singleton=1", [])
        .map_err(io)?;
    Ok(snapshot)
}
