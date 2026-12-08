//! 可信宿主的空间观测：SQLite当前连接缓存与派生索引编码占用，不包含业务正文。
use crate::*;
use composition_compat::ComponentValue;

/// 当前连接资源与库文件分配量的瞬时指标，不包含知识/原文正文
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "knowledge.storage_metrics", version = 1)]
pub struct StorageMetrics {
    /// 当前连接的 SQLite 页缓存使用量
    pub sqlite_cache_bytes: u64,
    /// 当前连接的 schema 内存使用量
    pub sqlite_schema_bytes: u64,
    /// 当前连接的 prepared statement 内存使用量
    pub sqlite_statement_bytes: u64,
    /// page_count × page_size；不包括单独 WAL 文件
    pub database_allocated_bytes: u64,
    /// vectors 表中编码字符串的总长度
    pub vector_encoded_bytes: u64,
}
impl KnowledgeStore {
    /// 只读瞬时采样，不执行checkpoint/VACUUM或改变缓存容量。
    pub fn storage_metrics(&self) -> Result<StorageMetrics> {
        let db = self.db.borrow();
        let pages: u64 =
            db.pragma_query_value(None, "page_count", |row| row.get(0))?;
        let page_size: u64 =
            db.pragma_query_value(None, "page_size", |row| row.get(0))?;
        Ok(StorageMetrics {
            sqlite_cache_bytes: status(
                &db,
                rusqlite::ffi::SQLITE_DBSTATUS_CACHE_USED,
            )?,
            sqlite_schema_bytes: status(
                &db,
                rusqlite::ffi::SQLITE_DBSTATUS_SCHEMA_USED,
            )?,
            sqlite_statement_bytes: status(
                &db,
                rusqlite::ffi::SQLITE_DBSTATUS_STMT_USED,
            )?,
            database_allocated_bytes: pages
                .checked_mul(page_size)
                .ok_or(Error::Budget)?,
            vector_encoded_bytes: db.query_row(
                "SELECT coalesce(sum(length(embedding)),0) FROM vectors",
                [],
                |row| row.get(0),
            )?,
        })
    }
}
fn status(db: &rusqlite::Connection, operation: i32) -> Result<u64> {
    let mut current = 0;
    let mut highest = 0;
    // SAFETY：连接被当前LocalSet的不可变RefCell借用保持存活；没有跨await或并发访问。
    // 两个输出指针均指向本栈帧有效i32，SQLite仅在同步调用期间写入，不持有指针。
    let code = unsafe {
        rusqlite::ffi::sqlite3_db_status(
            db.handle(),
            operation,
            &mut current,
            &mut highest,
            0,
        )
    };
    if code != rusqlite::ffi::SQLITE_OK {
        return Err(Error::Storage("SQLite状态采样失败".into()));
    }
    u64::try_from(current)
        .map_err(|_| Error::Storage("SQLite缓存状态为负数".into()))
}
