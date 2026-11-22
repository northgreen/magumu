//! 独占锁保护的业务检查点，不是诊断日志，也不是外部副作用重放队列
//!
//! 恢复只接受完整行，末尾撕裂可截去，已提交行损坏必须报错。
//! 未完成Run恢复为中断；不能仅凭恢复到某个任务状态就重执行文件写入或进程
use crate::{Result, RunState, Snapshot, TaskState};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

/// 追加式检查点及独占锁；锁随Journal释放，实际磁盘操作由组件层移出Actor执行
pub struct Journal {
    path: Option<PathBuf>,
    file: Option<File>,
    _lock: Option<File>,
}
impl Journal {
    pub fn memory() -> Self {
        Self {
            path: None,
            file: None,
            _lock: None,
        }
    }
    /// 先取得旁路lock文件的独占锁，再恢复最近完整快照并标记中断执行
    pub fn open(path: &Path) -> Result<(Self, Snapshot)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true).read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(path.with_extension("lock"))?;
        lock.try_lock().map_err(|e| {
            crate::Error::Io(format!(
                "journal is already in use or cannot be locked: {e}"
            ))
        })?;
        let file = options.open(path)?;
        let mut snapshot = Snapshot::default();
        if path.exists() {
            let bytes = std::fs::read(path)?;
            let complete = bytes
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            for line in BufReader::new(&bytes[..complete]).lines() {
                let line = line?;
                if !line.is_empty() {
                    snapshot = serde_json::from_str(&line)?;
                }
            }
            if complete < bytes.len() {
                OpenOptions::new()
                    .write(true)
                    .open(path)?
                    .set_len(complete as u64)?;
            }
        }
        for task in snapshot.tasks.values_mut() {
            if matches!(task.state, TaskState::Queued | TaskState::Blocked) {
                task.state = TaskState::Paused;
                task.revision += 1;
            }
            if matches!(
                task.state,
                TaskState::Running
                    | TaskState::AwaitingInput
                    | TaskState::Pausing
                    | TaskState::Cancelling
            ) {
                task.state = TaskState::Interrupted;
                task.revision += 1;
            }
        }
        for run in snapshot.runs.values_mut() {
            if !matches!(
                run.state,
                RunState::Completed
                    | RunState::Cancelled
                    | RunState::Failed
                    | RunState::Interrupted
            ) {
                run.state = RunState::Interrupted;
            }
        }
        for agent in snapshot.agents.values_mut() {
            agent.current = None;
            agent.queue.clear();
        }
        for interaction in snapshot.interactions.values_mut() {
            if interaction.answer.is_none() {
                interaction.expired = true;
            }
        }
        for tool in &mut snapshot.tools {
            if tool.state == "running" || tool.state == "awaiting_approval" {
                tool.state = "interrupted".into();
                tool.finished_ms = Some(crate::now_ms());
            }
        }
        tracing::info!(
            event = "journal_recovered",
            sequence = snapshot.sequence,
            agents = snapshot.agents.len(),
            tasks = snapshot.tasks.len(),
            runs = snapshot.runs.len(),
            "业务历史恢复完成"
        );
        let mut journal = Self {
            path: Some(path.into()),
            file: Some(file),
            _lock: Some(lock),
        };
        journal.append(&snapshot)?;
        Ok((journal, snapshot))
    }
    pub fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        // core身份只在当前进程有效，不将组件epoch/句柄写入业务恢复记录
        let persisted = (!snapshot.components.is_empty()).then(|| {
            let mut persisted = snapshot.clone();
            persisted.components.clear();
            persisted
        });
        let snapshot = persisted.as_ref().unwrap_or(snapshot);
        if let Some(file) = &mut self.file {
            serde_json::to_writer(&mut *file, snapshot)?;
            file.write_all(b"\n")?;
            file.sync_data()?;
        }
        if self.file.as_ref().is_some_and(|f| {
            f.metadata()
                .map(|m| m.len() > 32 * 1024 * 1024)
                .unwrap_or(false)
        }) {
            self.checkpoint(snapshot)?;
        }
        Ok(())
    }
    fn checkpoint(&mut self, snapshot: &Snapshot) -> Result<()> {
        let path = self.path.as_ref().expect("file journal");
        let temporary = path.with_extension("checkpoint.tmp");
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        serde_json::to_writer(&mut file, snapshot)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        self.file.take();
        std::fs::rename(&temporary, path)?;
        self.file = Some(OpenOptions::new().read(true).append(true).open(path)?);
        Ok(())
    }
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_retains_original_business_history_and_recovery_pauses_queues() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        snapshot.sessions.insert(
            1,
            crate::Session {
                recovery: crate::RecoveryState::default(),
                id: 1,
                messages: vec![crate::Message::text("user", "never lose this constraint")],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        snapshot.tasks.insert(
            2,
            crate::Task {
                id: 2,
                title: "queued".into(),
                acceptance: "".into(),
                assigned: None,
                parent: None,
                dependencies: vec![],
                state: crate::TaskState::Queued,
                revision: 0,
                lease: 0,
                attempts: vec![],
                result: None,
                error: None,
                authority: None,
                ceiling: None,
            },
        );
        journal.append(&snapshot).unwrap();
        journal.checkpoint(&snapshot).unwrap();
        drop(journal);
        let (_, restored) = Journal::open(&path).unwrap();
        assert_eq!(
            restored.sessions[&1].messages[0].content,
            "never lose this constraint"
        );
        assert_eq!(restored.tasks[&2].state, crate::TaskState::Paused);
        assert!(!path.with_extension("checkpoint.tmp").exists());
    }
}
