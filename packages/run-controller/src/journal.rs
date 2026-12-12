//! 独占锁保护的业务检查点；诊断日志与外部副作用重放队列由其他组件维护
//!
//! 恢复只接受完整行，末尾撕裂可截去，已提交行损坏必须报错。
//! 未完成Run恢复为中断；不能仅凭恢复到某个任务状态就重执行文件写入或进程
use crate::checkpoint::Timing;
pub(crate) mod history;
use crate::{Result, RunState, Snapshot, TaskState};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

/// 追加式检查点及独占锁；锁随Journal释放，实际磁盘操作由组件层移出Actor执行
pub struct Journal {
    path: Option<PathBuf>,
    file: Option<File>,
    _lock: Option<File>,
    baseline_bytes: u64,
    appended_records: usize,
}
impl Journal {
    /// 创建无文件的离线日志，不加锁也不产生持久化确认
    pub fn memory() -> Self {
        Self {
            path: None,
            file: None,
            _lock: None,
            baseline_bytes: 0,
            appended_records: 0,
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
        let mut baseline_bytes = 0;
        let mut records = 0usize;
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
                    records += 1;
                }
            }
            baseline_bytes = bytes[..complete]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(0, |index| (index + 1) as u64);
            if complete < bytes.len() {
                OpenOptions::new()
                    .write(true)
                    .open(path)?
                    .set_len(complete as u64)?;
            }
        }
        crate::btw_persistence::remove(&mut snapshot, None);
        crate::mailbox::recover_mail(&mut snapshot);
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
        for turn in snapshot.turns.values_mut() {
            if !turn.execution.state.terminal() {
                turn.execution.state = TaskState::Paused;
                turn.execution.revision += 1;
            }
        }
        for execution in snapshot.internal_executions.values_mut() {
            if !execution.state.terminal() {
                execution.state = TaskState::Interrupted;
                execution.revision += 1;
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
        let interrupted_reviews = snapshot
            .task_metadata
            .iter()
            .filter_map(|(id, metadata)| {
                let binding = metadata.review_of.as_ref()?;
                let task = snapshot.tasks.get(id)?;
                (task.state == TaskState::Interrupted).then_some(binding.task)
            })
            .collect::<Vec<_>>();
        for task in interrupted_reviews {
            snapshot
                .task_metadata
                .entry(task)
                .or_default()
                .review_blocked =
                Some("审查执行在恢复前中断，等待可信干预".into());
        }
        for status in snapshot.resources.values_mut() {
            if !status.released {
                status.reserved_disk_bytes = 0;
                status.global_reserved_disk_bytes = 0;
                status.released = true;
                status.stale = true;
                status.revision = status.revision.saturating_add(1);
            }
        }
        for agent in snapshot.agents.values_mut() {
            agent.current = None;
            agent.queue.clear();
        }
        for domain in snapshot.subagents.values_mut() {
            domain.agent.current = None;
            domain.agent.queue.clear();
            domain.drained = true;
        }
        for item in &mut snapshot.interjections {
            if !item.delivered {
                item.run = None;
            }
        }
        for interaction in snapshot.interactions.values_mut() {
            if interaction.answer.is_none() {
                interaction.expired = true;
            }
        }
        for tool in &mut snapshot.tools {
            if matches!(
                tool.state.as_str(),
                "running"
                    | "awaiting_approval"
                    | "awaiting_resource"
                    | "awaiting_batch"
            ) {
                tool.state = "interrupted".into();
                tool.finished_ms.get_or_insert_with(crate::now_ms);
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
            baseline_bytes,
            appended_records: records.saturating_sub(1),
        };
        journal.append(&snapshot)?;
        Ok((journal, snapshot))
    }
    /// 追加一个完整检查点，显式 flush 后同步文件才返回成功
    ///
    /// 不重放外部副作用；序列化/写入失败返回错误，调用者不能盲目重复追加
    pub fn append(&mut self, snapshot: &Snapshot) -> Result<()> {
        self.append_with_limit(snapshot, 32 * 1024 * 1024)
    }
    fn append_with_limit(
        &mut self,
        snapshot: &Snapshot,
        growth_limit: u64,
    ) -> Result<()> {
        if self.path.is_none() {
            return Ok(());
        }
        let file = self.file.as_ref().ok_or_else(|| {
            crate::Error::Io(
                "journal file unavailable after checkpoint failure".into(),
            )
        })?;
        // 单条基线可大于阈值；至少积累两条新增记录后才压实。
        let compact = self.appended_records >= 2
            && file.metadata()?.len().saturating_sub(self.baseline_bytes)
                >= growth_limit;
        if compact {
            return self.checkpoint(snapshot);
        }
        // core 身份和 BTW 内容仅保留在当前进程。
        let persisted = crate::btw_persistence::persistent(snapshot);
        let snapshot = &persisted;
        let file = self.file.as_mut().expect("checked file journal");
        write_snapshot(&mut *file, snapshot)?;
        measure(snapshot.sequence, "sync_data", || Ok(file.sync_data()?))?;
        if self.baseline_bytes == 0 {
            self.baseline_bytes = file.metadata()?.len();
        } else {
            self.appended_records += 1;
        }
        Ok(())
    }
    fn checkpoint(&mut self, snapshot: &Snapshot) -> Result<()> {
        let persisted = crate::btw_persistence::persistent(snapshot);
        let snapshot = &persisted;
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
        write_snapshot(&mut file, snapshot)?;
        measure(snapshot.sequence, "sync_all", || Ok(file.sync_all()?))?;
        drop(file);
        self.file.take();
        std::fs::rename(&temporary, path)?;
        self.file =
            Some(OpenOptions::new().read(true).append(true).open(path)?);
        self.baseline_bytes = self.file.as_ref().unwrap().metadata()?.len();
        self.appended_records = 0;
        Ok(())
    }
    /// 返回文件来源；内存 Journal 为 None，不向模型授予该路径访问能力
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

/// JSON转义会把长正文切成大量小片段；合并写入，避免每个换行一次系统调用。
/// 显式flush后调用者才能sync文件并确认检查点，不能依赖Drop忽略写入错误。
fn write_snapshot(writer: impl Write, snapshot: &Snapshot) -> Result<()> {
    // BufWriter在编码时也可能写入；write_flush包含encode，耗时不可相加。
    measure(snapshot.sequence, "write_flush", || {
        let mut writer = BufWriter::new(writer);
        measure(snapshot.sequence, "encode", || {
            Ok(serde_json::to_writer(&mut writer, snapshot)?)
        })?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        Ok(())
    })
}

fn measure<T>(
    sequence: u64,
    phase: &'static str,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let timing = Timing::new(sequence, phase);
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
mod tests {
    use super::*;
    use magumu_tasks::TaskBudgetExt;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        #[test]
        fn unfinished_tools_recover_without_losing_actual_return_time(
            state in prop::sample::select(vec![
                "running",
                "awaiting_approval",
                "awaiting_resource",
                "awaiting_batch",
            ]),
            finished_ms in prop::option::of(1u64..1_000_000),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("session.jsonl");
            let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
            snapshot.tools.push(crate::ToolExecution {
                tool_session: None,
                tool_generation: 0,
                approval: None,
                id: "returned".into(),
                run: 1,
                agent: 1,
                name: "test.batch".into(),
                arguments: serde_json::json!({}),
                state: state.into(),
                output: None,
                error: None,
                progress: String::new(),
                started_ms: 1,
                finished_ms,
            });
            journal.checkpoint(&snapshot).unwrap();
            drop(journal);

            let (_, restored) = Journal::open(&path).unwrap();
            let tool = &restored.tools[0];
            prop_assert_eq!(tool.state.as_str(), "interrupted");
            prop_assert!(tool.finished_ms.is_some());
            if let Some(actual_return) = finished_ms {
                prop_assert_eq!(tool.finished_ms, Some(actual_return));
            }
            prop_assert_eq!(&tool.output, &None);
            prop_assert_eq!(&tool.error, &None);
        }

        #[test]
        fn small_records_keep_exact_bytes_and_recover(
            content in "[a-z\"\\\\\n中]{0,128}",
            sequence in 1u64..1000,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("session.jsonl");
            let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
            snapshot.sequence = sequence;
            snapshot.notices.push(content);
            let mut expected = serde_json::to_vec(&snapshot).unwrap();
            expected.push(b'\n');
            journal.checkpoint(&snapshot).unwrap();
            prop_assert_eq!(std::fs::read(&path).unwrap(), expected.clone());
            journal.append(&snapshot).unwrap();
            let appended = [expected.as_slice(), expected.as_slice()].concat();
            prop_assert_eq!(std::fs::read(&path).unwrap(), appended);
            drop(journal);
            let (_, restored) = Journal::open(&path).unwrap();
            prop_assert_eq!(restored.sequence, sequence);
            prop_assert_eq!(restored.notices, snapshot.notices);
        }

        #[test]
        fn measured_write_preserves_flush_and_write_failures(
            content in "[a-z\"\\\\\n中]{0,128}",
            fail_flush in any::<bool>(),
        ) {
            let mut snapshot = Snapshot::default();
            snapshot.notices.push(content);
            let mut writer = ObservedWriter {
                fail_flush,
                fail_write: !fail_flush,
                ..ObservedWriter::default()
            };
            let error = write_snapshot(&mut writer, &snapshot).unwrap_err();
            prop_assert!(matches!(error, crate::Error::Io(_)));
            if fail_flush {
                let mut expected = serde_json::to_vec(&snapshot).unwrap();
                expected.push(b'\n');
                prop_assert_eq!(writer.bytes, expected);
            }
        }

        #[test]
        fn growth_budget_excludes_large_baseline_and_recovers_latest(
            content in "[a-z\"\\\\\n中]{512,1024}",
            budget_records in 1u64..6,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("session.jsonl");
            let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
            snapshot.notices.push(content);
            journal.checkpoint(&snapshot).unwrap();
            let baseline = journal.baseline_bytes;
            let limit = baseline * budget_records;
            let cycle = budget_records.max(2) + 1;

            for sequence in 1..=9 {
                snapshot.sequence = sequence;
                journal.append_with_limit(&snapshot, limit).unwrap();
                let records = sequence % cycle;
                prop_assert_eq!(journal.appended_records, records as usize);
                let bytes = std::fs::read(&path).unwrap();
                prop_assert_eq!(
                    bytes.iter().filter(|byte| **byte == b'\n').count(),
                    records as usize + 1,
                );
                let latest = bytes.split(|byte| *byte == b'\n')
                    .filter(|line| !line.is_empty()).next_back().unwrap();
                let restored: Snapshot = serde_json::from_slice(latest).unwrap();
                prop_assert_eq!(restored.sequence, sequence);
                prop_assert_eq!(&restored.notices, &snapshot.notices);
            }

            let appended = journal.appended_records;
            drop(journal);
            let (journal, restored) = Journal::open(&path).unwrap();
            prop_assert_eq!(restored.sequence, snapshot.sequence);
            prop_assert_eq!(restored.notices, snapshot.notices);
            prop_assert_eq!(journal.baseline_bytes, baseline);
            prop_assert_eq!(journal.appended_records, appended + 1);
        }
    }

    #[test]
    fn compaction_failure_preserves_previous_record_and_reports_io() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        for sequence in 1..=2 {
            snapshot.sequence = sequence;
            journal.append_with_limit(&snapshot, 1).unwrap();
        }
        let committed = std::fs::read(&path).unwrap();
        let temporary = path.with_extension("checkpoint.tmp");
        std::fs::create_dir(&temporary).unwrap();
        snapshot.sequence = 3;
        assert!(matches!(
            journal.append_with_limit(&snapshot, 1),
            Err(crate::Error::Io(_))
        ));
        // 压实失败前没有先追加当前快照，亦未推进累计记录。
        assert_eq!(std::fs::read(&path).unwrap(), committed);
        assert_eq!(journal.appended_records, 2);
        std::fs::remove_dir(temporary).unwrap();
        journal.append_with_limit(&snapshot, 1).unwrap();
        assert_eq!(journal.appended_records, 0);
        drop(journal);
        let (_, restored) = Journal::open(&path).unwrap();
        assert_eq!(restored.sequence, 3);
    }

    #[cfg(unix)]
    #[test]
    fn failed_checkpoint_rename_keeps_subsequent_appends_failing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, snapshot) = Journal::open(&path).unwrap();
        for _ in 0..2 {
            journal.append_with_limit(&snapshot, 1).unwrap();
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            journal.append_with_limit(&snapshot, 1),
            Err(crate::Error::Io(_))
        ));
        assert!(journal.file.is_none());
        assert!(matches!(
            journal.append(&snapshot),
            Err(crate::Error::Io(_))
        ));
    }

    #[derive(Default)]
    struct ObservedWriter {
        bytes: Vec<u8>,
        writes: usize,
        fail_flush: bool,
        fail_write: bool,
    }
    impl Write for ObservedWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.fail_write {
                return Err(std::io::Error::other("write failed"));
            }
            self.writes += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.fail_flush {
                return Err(std::io::Error::other("flush failed"));
            }
            Ok(())
        }
    }
    #[test]
    fn long_escaped_snapshot_batches_writes_and_preserves_the_complete_record()
    {
        // 准备：真实长代码正文含换行、引号和非ASCII字符。
        let content = "let value = \"中文历史\";\n".repeat(48_800);
        let mut snapshot = Snapshot::default();
        snapshot.notices.push(content);
        let mut writer = ObservedWriter::default();

        // 触发：使用与追加及压实相同的写入路径。
        write_snapshot(&mut writer, &snapshot).unwrap();

        // 断言：小转义片段不得逐一触发底层写入，JSONL原文与换行完整。
        assert!(writer.writes <= writer.bytes.len() / 4096 + 1);
        assert_eq!(writer.bytes.last(), Some(&b'\n'));
        let recovered: Snapshot =
            serde_json::from_slice(&writer.bytes).unwrap();
        assert_eq!(recovered.notices, snapshot.notices);
    }
    #[test]
    fn checkpoint_flush_failure_is_not_a_successful_write() {
        let mut writer = ObservedWriter {
            fail_flush: true,
            ..ObservedWriter::default()
        };
        assert!(matches!(
            write_snapshot(&mut writer, &Snapshot::default()),
            Err(crate::Error::Io(_))
        ));
    }
    #[test]
    fn checkpoint_retains_original_business_history_and_recovery_pauses_queues()
    {
        recover_task_budget(false);
    }

    #[test]
    fn checkpoint_recovers_task_with_omitted_budget() {
        recover_task_budget(true);
    }

    fn recover_task_budget(omit_budget: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
        snapshot.sessions.insert(
            1,
            crate::Session {
                recovery: crate::RecoveryState::default(),
                id: 1,
                messages: vec![crate::Message::text(
                    "user",
                    "never lose this constraint",
                )],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        snapshot.tasks.insert(
            2,
            crate::Task {
                budget: crate::TaskBudget::default().freeze(Some(32)).unwrap(),
                usage: crate::TaskUsage::default(),
                completion: None,
                acceptance: "".into(),
                parent: None,
                dependencies: vec![],
                execution: crate::Execution {
                    blocks: vec![],
                    id: 2,
                    title: "queued".into(),
                    assigned: None,
                    state: crate::TaskState::Queued,
                    revision: 0,
                    lease: 0,
                    attempts: vec![],
                    result: None,
                    error: None,
                    authority: None,
                    ceiling: None,
                    handoff_ceilings: Default::default(),
                },
            },
        );
        journal.append(&snapshot).unwrap();
        journal.checkpoint(&snapshot).unwrap();
        drop(journal);
        if omit_budget {
            let mut value = serde_json::to_value(&snapshot).unwrap();
            value["tasks"]["2"]
                .as_object_mut()
                .unwrap()
                .remove("budget");
            // 复现存档缺失字段，经真实Journal读取边界恢复。
            std::fs::write(&path, format!("{value}\n")).unwrap();
        }
        let (_, restored) = Journal::open(&path).unwrap();
        assert_eq!(
            restored.sessions[&1].messages[0].content,
            "never lose this constraint"
        );
        assert_eq!(restored.tasks[&2].state, crate::TaskState::Paused);
        let budget = &restored.tasks[&2].budget;
        assert_eq!(budget.max_model_requests, (!omit_budget).then_some(32));
        assert_eq!(budget.max_input_tokens, None);
        assert_eq!(budget.max_output_tokens, None);
        assert_eq!(budget.max_tool_calls, None);
        assert!(!path.with_extension("checkpoint.tmp").exists());
    }
}
