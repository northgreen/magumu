//! 将本事务脏地址固化成可跨提交读取的版本。
use super::io;
use crate::Result;
use rusqlite::{Connection, params};

pub(super) fn mark_deleted(connection: &Connection) -> Result<()> {
    connection
        .execute(
            "INSERT OR IGNORE INTO entity_dirty
         SELECT namespace,owner,k FROM entities e WHERE NOT EXISTS(
           SELECT 1 FROM seen s WHERE s.namespace=e.namespace
           AND s.owner=e.owner AND s.k=e.k)",
            [],
        )
        .map_err(io)?;
    Ok(())
}

pub(super) fn capture(connection: &Connection, generation: i64) -> Result<()> {
    connection
        .execute(
            "INSERT INTO root_versions SELECT generation,seq,next_id
         FROM entity_head WHERE singleton=1",
            [],
        )
        .map_err(io)?;
    connection
        .execute(
            "INSERT INTO entity_versions
         SELECT d.namespace,d.owner,d.k,?1,e.k IS NULL,
           coalesce(e.fingerprint,x''),coalesce(e.bytes,0)
         FROM entity_dirty d LEFT JOIN entities e
         ON e.namespace=d.namespace AND e.owner=d.owner AND e.k=d.k",
            [generation],
        )
        .map_err(io)?;
    connection
        .execute(
            "INSERT INTO entity_version_chunks
         SELECT c.namespace,c.owner,c.k,?1,c.ordinal,c.body
         FROM entity_chunks c JOIN entity_dirty d
         ON c.namespace=d.namespace AND c.owner=d.owner AND c.k=d.k",
            [generation],
        )
        .map_err(io)?;
    Ok(())
}

/// 发布前只保留最终持久投影，在同一事务内重建初始读取根。
/// 保持 entity_head 代次，以便迁移回执与发布根保持一致。
pub(super) fn clean(connection: &Connection) -> Result<()> {
    let transaction = connection.unchecked_transaction().map_err(io)?;
    transaction
        .execute_batch(
            "DELETE FROM root_versions;
         DELETE FROM entity_dirty;
         INSERT INTO entity_dirty SELECT namespace,owner,k FROM entities;",
        )
        .map_err(io)?;
    let generation: i64 = transaction
        .query_row(
            "SELECT generation FROM entity_head WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(io)?;
    capture(&transaction, generation)?;
    transaction
        .execute("DELETE FROM entity_dirty", params![])
        .map_err(io)?;
    transaction.commit().map_err(io)
}
