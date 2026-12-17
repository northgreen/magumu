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

use crate::{Result, Snapshot, coordinator::snapshot_export::RetainedRuns};
use entities::{EntityJournal, RunPayloadResidency};
use rusqlite::params;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
};

/// 实体检查点及独占锁；磁盘操作由组件层移出 Actor 执行。
pub struct Journal {
    path: Option<PathBuf>,
    database: Option<EntityJournal>,
    retained_sessions: BTreeSet<crate::Id>,
    run_payloads: RunPayloadResidency,
    _lock: Option<File>,
}

/// 按持久 Run 成员键读取的归档身份。
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, composition_compat::ComponentValue,
)]
#[component_value(name = "app.journal_run_metadata", version = 1)]
pub(crate) struct RunMetadata {
    pub(crate) id: crate::Id,
    pub(crate) agent: crate::Id,
    pub(crate) task: crate::Id,
}

/// Journal 与其已确认的启动快照，作为不可拆分的宿主启动输入。
pub struct JournalStartup {
    journal: Journal,
    snapshot: Snapshot,
    retained_runs: Option<RetainedRuns>,
}

impl JournalStartup {
    /// 打开引用会话和 Run 头部，绑定冷载荷计数与已提交的签名根。
    pub fn open_referenced(path: &Path) -> Result<Self> {
        let (journal, snapshot) = Journal::open_with(
            path,
            EntityJournal::open_referenced_with_retired_runs,
        )?;
        let retained_runs = journal.capture_retained_runs()?;
        Ok(Self {
            journal,
            snapshot,
            retained_runs,
        })
    }

    /// 创建不含持久历史的启动输入。
    pub fn memory() -> Self {
        Self {
            journal: Journal::memory(),
            snapshot: Snapshot::default(),
            retained_runs: None,
        }
    }

    pub(crate) fn into_parts(
        self,
    ) -> (Journal, Snapshot, Option<RetainedRuns>) {
        (self.journal, self.snapshot, self.retained_runs)
    }
}

impl Journal {
    /// 创建无文件的离线日志，持久写入为空操作。
    pub fn memory() -> Self {
        Self {
            path: None,
            database: None,
            retained_sessions: BTreeSet::new(),
            run_payloads: RunPayloadResidency::default(),
            _lock: None,
        }
    }

    /// 取得来源旁路锁，打开实体库并恢复中断的执行。
    ///
    /// 首次打开会迁移旧 JSONL；完整来源文件始终保留。
    pub fn open(path: &Path) -> Result<(Self, Snapshot)> {
        Self::open_with(path, |path| {
            let (database, snapshot) = EntityJournal::open_for_startup(path)?;
            Ok((
                database,
                snapshot,
                BTreeSet::new(),
                RunPayloadResidency::default(),
            ))
        })
    }

    /// 恢复当前根引用的会话，其余会话由 Journal 保存并按需读取。
    pub fn open_referenced(path: &Path) -> Result<(Self, Snapshot)> {
        Self::open_with(path, |path| {
            let (database, snapshot, retained) =
                EntityJournal::open_referenced(path)?;
            Ok((database, snapshot, retained, RunPayloadResidency::default()))
        })
    }

    fn open_with(
        path: &Path,
        restore: impl FnOnce(
            &Path,
        ) -> Result<(
            EntityJournal,
            Snapshot,
            BTreeSet<crate::Id>,
            RunPayloadResidency,
        )>,
    ) -> Result<(Self, Snapshot)> {
        let database_path = backend::database_path(path)?;
        let lock = backend::acquire_lock(path)?;
        if !backend::exists(&database_path)? {
            migration::create(path, &database_path)?;
        }
        let (database, mut snapshot, retained_sessions, run_payloads) =
            backend::open_existing(&database_path, restore)?;
        recovery::recover(&mut snapshot);
        let registered_tails = register_appended_sources(&mut snapshot)?;
        let archive_current = archive_is_current(&database, &snapshot)?;
        let reuse_messages = !registered_tails && archive_current;
        let mut journal = Self {
            path: Some(path.into()),
            database: Some(database),
            retained_sessions,
            run_payloads,
            _lock: Some(lock),
        };
        if reuse_messages {
            let bases = crate::btw_persistence::message_heads(&snapshot, None);
            let metadata =
                crate::btw_persistence::persistent_tail(&mut snapshot, &bases)?;
            journal.append_incremental(&metadata, &bases)?;
        } else {
            journal.append(&snapshot)?;
        }
        Ok((journal, snapshot))
    }

    /// 原子写入已变化实体，SQLite FULL 同步完成后返回。
    ///
    /// BTW 与组件进程态沿用原有持久投影；外部副作用由调用方确认。
    pub fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        if self.database.is_none() {
            return Ok(());
        }
        self.commit_checkpoint(
            &crate::btw_persistence::persistent(snapshot),
            None,
            self.retention_after(snapshot),
        )
    }

    /// 提交已过滤的检查点元数据及新消息尾段；基线使用绝对序数。
    pub(crate) fn append_incremental(
        &mut self,
        snapshot: &Snapshot,
        message_bases: &BTreeMap<crate::Id, usize>,
    ) -> Result<()> {
        self.commit_checkpoint(
            snapshot,
            Some(message_bases),
            self.retention_after(snapshot),
        )
    }

    fn commit_checkpoint(
        &mut self,
        snapshot: &Snapshot,
        message_bases: Option<&BTreeMap<crate::Id, usize>>,
        retained: BTreeSet<crate::Id>,
    ) -> Result<()> {
        let Some(database) = self.database.as_mut() else {
            return Ok(());
        };
        measure(snapshot.sequence, "entity_commit", || {
            if message_bases.is_none()
                && self.retained_sessions.is_empty()
                && self.run_payloads.is_empty()
            {
                return database.commit(snapshot);
            }
            database.commit_checkpoint(
                snapshot,
                message_bases,
                &retained,
                &BTreeSet::new(),
                &self.run_payloads,
            )
        })?;
        self.retained_sessions = retained;
        Ok(())
    }

    pub(crate) fn retained_sessions(&self) -> &BTreeSet<crate::Id> {
        &self.retained_sessions
    }

    fn retention_after(&self, snapshot: &Snapshot) -> BTreeSet<crate::Id> {
        // Promotion only takes effect after the checkpoint is durable.
        self.retained_sessions
            .iter()
            .copied()
            .filter(|id| !snapshot.sessions.contains_key(id))
            .collect()
    }

    /// 只读持久实体根，沿用来源路径定位已发布的 SQLite 库。
    ///
    /// 此操作保持执行状态原样，适用于持久确认探针。
    pub fn read_latest(path: &Path) -> Result<Snapshot> {
        backend::read_latest(&backend::database_path(path)?)
    }

    pub(crate) fn load_run_metadata(
        &self,
        id: crate::Id,
    ) -> Result<RunMetadata> {
        let database = self.database.as_ref().ok_or(crate::Error::Recovery(
            magumu_session_api::RecoveryError::NotDurable,
        ))?;
        database.load_run_metadata(id)
    }

    pub(crate) fn load_session(&self, id: crate::Id) -> Result<crate::Session> {
        let database = self.database.as_ref().ok_or(crate::Error::Recovery(
            magumu_session_api::RecoveryError::NotDurable,
        ))?;
        let present: bool = database
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM entities
                 WHERE namespace='sessions' AND owner='' AND k=?1)",
                [id.to_string()],
                |row| row.get(0),
            )
            .map_err(backend::io)?;
        if !present {
            return Err(crate::Error::Unknown(format!("会话 {id}")));
        }
        database.load_session(id)
    }

    /// 只读查询持久实体根的写入代次。
    pub fn durable_generation(path: &Path) -> Result<u64> {
        backend::durable_generation(&backend::database_path(path)?)
    }

    pub fn legacy_message_session(
        &self,
        run: crate::Id,
    ) -> Result<Option<crate::Id>> {
        self.find_legacy_message_session(run, |_| true)
    }

    /// Read the exact persisted Run association for an archived ordinal.
    pub(crate) fn retained_message_run(
        &self,
        session: crate::Id,
        ordinal: u64,
    ) -> magumu_session_api::history::HistoryResult<Option<crate::Id>> {
        use magumu_session_api::history::HistoryError;
        if !self.retained_sessions.contains(&session) {
            return Err(HistoryError::MissingSource);
        }
        let database =
            self.database.as_ref().ok_or(HistoryError::NotDurable)?;
        entities::run_locator::message_run(
            database.connection(),
            session,
            ordinal,
        )
        .map_err(|_| HistoryError::StorageCorrupt)
    }

    pub(crate) fn retained_legacy_message_session(
        &self,
        run: crate::Id,
    ) -> Result<Option<crate::Id>> {
        self.find_legacy_message_session(run, |id| {
            self.retained_sessions.contains(&id)
        })
    }

    fn find_legacy_message_session(
        &self,
        run: crate::Id,
        include: impl Fn(crate::Id) -> bool,
    ) -> Result<Option<crate::Id>> {
        let Some(database) = &self.database else {
            return Ok(None);
        };
        entities::run_locator::first_session(
            database.connection(),
            run,
            include,
        )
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

fn archive_is_current(
    database: &EntityJournal,
    snapshot: &Snapshot,
) -> Result<bool> {
    for session in snapshot.sessions.values() {
        let count = session.recovery.sources.len();
        if count > session.messages.len() {
            return Ok(false);
        }
        if archive_prefix_len(
            database.connection(),
            &session.recovery.project.id,
            session.id,
        )? != count as u64
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Verify the contiguous ordinal prefix required by append-only archival.
fn archive_prefix_len(
    connection: &rusqlite::Connection,
    project: &str,
    session: crate::Id,
) -> Result<u64> {
    let mut statement = connection
        .prepare_cached(
            "SELECT ordinal FROM messages WHERE project=?1 AND session=?2
             ORDER BY ordinal",
        )
        .map_err(backend::io)?;
    let mut rows = statement
        .query(params![project, session.to_be_bytes()])
        .map_err(backend::io)?;
    let mut count = 0u64;
    while let Some(row) = rows.next().map_err(backend::io)? {
        let ordinal: Vec<u8> = row.get(0).map_err(backend::io)?;
        if ordinal != count.to_be_bytes() {
            return Err(crate::Error::Io(format!(
                "non-contiguous archive ordinals for session {session} \
                 in project {project:?}: expected {count}",
            )));
        }
        count += 1;
    }
    Ok(count)
}

/// 在检查点边界登记正式会话中新接受的原文，供事务和实时读端共用。
pub(crate) fn register_appended_sources(
    snapshot: &mut Snapshot,
) -> Result<bool> {
    let ephemeral: std::collections::BTreeSet<_> = snapshot
        .subagents
        .values()
        .filter(|domain| domain.read_only)
        .map(|domain| domain.agent.session)
        .collect();
    let mut sessions = snapshot
        .sessions
        .values_mut()
        .filter(|session| {
            !session.recovery.project.id.is_empty()
                && session.recovery.sources.len() != session.messages.len()
                && !ephemeral.contains(&session.id)
        })
        .peekable();
    let had_tails = sessions.peek().is_some();
    magumu_context::register_appended_sources(sessions)
        .map_err(crate::Error::Recovery)?;
    Ok(had_tails)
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
