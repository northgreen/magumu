//! 独占锁保护的实体检查点；原始 JSONL 在迁移后继续保留。
//!
//! 运行恢复只调整进程态；持久确认继续由受管 Journal 组件负责。
mod backend;
mod entities;
pub(crate) mod history;
mod import_entities;
mod import_stream;
mod migration;
mod query;
mod recovery;

use crate::{Result, Snapshot};
use entities::EntityJournal;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// 实体检查点及独占锁；磁盘操作由组件层移出 Actor 执行。
pub struct Journal {
    path: Option<PathBuf>,
    database: Option<EntityJournal>,
    _lock: Option<File>,
}

impl Journal {
    /// 创建无文件的离线日志，持久写入为空操作。
    pub fn memory() -> Self {
        Self {
            path: None,
            database: None,
            _lock: None,
        }
    }

    /// 取得来源旁路锁，打开实体库并恢复中断的执行。
    ///
    /// 首次打开会迁移旧 JSONL；完整来源文件始终保留。
    pub fn open(path: &Path) -> Result<(Self, Snapshot)> {
        let database_path = backend::database_path(path)?;
        let lock = backend::acquire_lock(path)?;
        if !backend::exists(&database_path)? {
            migration::create(path, &database_path)?;
        }
        // TODO：分页消费者接替后移除此处完整 Snapshot 恢复适配。
        let (database, mut snapshot) = backend::open_existing(&database_path)?;
        recovery::recover(&mut snapshot);
        register_appended_sources(&mut snapshot)?;
        let mut journal = Self {
            path: Some(path.into()),
            database: Some(database),
            _lock: Some(lock),
        };
        journal.append(&snapshot)?;
        Ok((journal, snapshot))
    }

    /// 原子写入已变化实体，SQLite FULL 同步完成后返回。
    ///
    /// BTW 与组件进程态沿用原有持久投影；外部副作用由调用方确认。
    pub fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        let Some(database) = self.database.as_mut() else {
            return Ok(());
        };
        let persisted = crate::btw_persistence::persistent(snapshot);
        measure(snapshot.sequence, "entity_commit", || {
            database.commit(&persisted)
        })
    }

    /// 只读持久实体根，沿用来源路径定位已发布的 SQLite 库。
    ///
    /// 此操作保持执行状态原样，适用于持久确认探针。
    pub fn read_latest(path: &Path) -> Result<Snapshot> {
        backend::read_latest(&backend::database_path(path)?)
    }

    /// 只读查询持久实体根的写入代次。
    pub fn durable_generation(path: &Path) -> Result<u64> {
        backend::durable_generation(&backend::database_path(path)?)
    }

    /// 返回原始来源路径；内存 Journal 返回 None。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 借用生产连接上的只读历史；内存模式返回 NotDurable。
    pub(crate) fn history(
        &self,
    ) -> magumu_session_api::history::HistoryResult<&history::HistoryStore>
    {
        self.database
            .as_ref()
            .map(EntityJournal::history)
            .ok_or(magumu_session_api::history::HistoryError::NotDurable)
    }
}

/// 在检查点边界登记正式会话中新接受的原文，供事务和实时读端共用。
pub(crate) fn register_appended_sources(snapshot: &mut Snapshot) -> Result<()> {
    let ephemeral: std::collections::BTreeSet<_> = snapshot
        .subagents
        .values()
        .filter(|domain| domain.read_only)
        .map(|domain| domain.agent.session)
        .collect();
    let sessions = snapshot.sessions.values_mut().filter(|session| {
        !session.recovery.project.id.is_empty()
            && session.recovery.sources.len() != session.messages.len()
            && !ephemeral.contains(&session.id)
    });
    magumu_context::register_appended_sources(sessions)
        .map_err(crate::Error::Recovery)
}

// 旧存档夹具与流式迁移共用的 golden writer。
#[cfg(test)]
fn write_snapshot(
    writer: impl std::io::Write,
    snapshot: &Snapshot,
) -> Result<()> {
    use std::io::{BufWriter, Write};
    let mut writer = BufWriter::new(writer);
    serde_json::to_writer(&mut writer, snapshot)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

fn measure<T>(
    sequence: u64,
    phase: &'static str,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let timing = crate::checkpoint::Timing::new(sequence, phase);
    let result = operation();
    if let Some(timing) = timing {
        timing.finish("returned", result.as_ref().err());
    }
    result
}

#[cfg(test)]
#[path = "journal/btw_tests.rs"]
mod btw_tests;
#[cfg(test)]
#[path = "journal/tests.rs"]
mod tests;
