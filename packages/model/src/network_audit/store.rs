//! 单写者有界元数据存储；写盘确认先于required请求发送。
use super::{Failure, Outcome, Page, Progress, Record, Settings, Start};
#[path = "store_content.rs"]
mod content_store;
#[path = "stored_record.rs"]
mod stored_record;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

pub(super) struct Store {
    settings: Settings,
    root: Option<PathBuf>,
    _lock: Option<File>,
    records: BTreeMap<u64, Record>,
    bodies: BTreeMap<(u64, u32), super::BodyPart>,
    secrets: super::SecretRegistry,
    next: u64,
    pub gaps: u64,
    evicted: u64,
    unavailable: bool,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fail_full: bool,
}
impl Store {
    pub fn with_secrets(mut self, secrets: super::SecretRegistry) -> Self {
        self.secrets = secrets;
        self
    }
    pub fn open(settings: Settings, root: Option<PathBuf>) -> Self {
        let mut store = Self {
            settings,
            root,
            _lock: None,
            records: BTreeMap::new(),
            bodies: BTreeMap::new(),
            secrets: std::sync::Arc::new(std::sync::RwLock::new(vec![])),
            next: 1,
            gaps: 0,
            evicted: 0,
            unavailable: false,
            #[cfg(all(test, target_os = "linux"))]
            fail_full: false,
        };
        // 已有档案立即恢复；从未发生请求的宿主不创建目录或持有文件锁。
        // 其他元数据错误仍交给load报告，避免把权限错误当成“尚无档案”。
        let existing =
            store
                .root
                .as_ref()
                .is_some_and(|root| match fs::symlink_metadata(root) {
                    Ok(_) => true,
                    Err(error) => error.kind() != std::io::ErrorKind::NotFound,
                });
        if existing && let Err(failure) = store.load() {
            tracing::warn!(
                event = "network_audit_store_unavailable",
                phase = "restore",
                failure_kind = ?failure,
                "网络记录恢复失败，后续保存将报告缺口"
            );
            store.unavailable = true;
            store.gaps += 1;
        }
        store
    }
    fn load(&mut self) -> Result<(), Failure> {
        let Some(root) = self.root.clone() else {
            return Ok(());
        };
        private_directory(&root)?;
        let lock = private_file(&root.join("audit.lock"), false)?;
        lock.try_lock().map_err(|_| Failure::Storage)?;
        self._lock = Some(lock);
        for (index, entry) in fs::read_dir(&root)
            .map_err(|_| Failure::Storage)?
            .enumerate()
        {
            // 拒绝无界外部目录；最多保留配置容量及一个原子替换临时文件。
            if index > self.settings.max_records as usize + 2 {
                return Err(Failure::Capacity);
            }
            let path = entry.map_err(|_| Failure::Storage)?.path();
            if path.extension().is_none_or(|value| value != "json") {
                continue;
            }
            let metadata =
                fs::symlink_metadata(&path).map_err(|_| Failure::Storage)?;
            if !metadata.file_type().is_file() || metadata.len() > 4096 {
                return Err(Failure::Storage);
            }
            let _secure = private_file(&path, false)?;
            let bytes = fs::read(&path).map_err(|_| Failure::Storage)?;
            let mut record = stored_record::decode(&bytes)?;
            self.next = self.next.max(record.id.saturating_add(1));
            if record.finished_ms.is_none() {
                record.finished_ms = Some(crate::now_ms());
                record.outcome = Some(Outcome::Interrupted);
                record.gap = true;
                self.persist(&record)?;
            }
            if record.gap {
                self.gaps = self.gaps.saturating_add(1);
            }
            self.records.insert(record.id, record);
        }
        self.prune(false)
    }
    pub fn begin(&mut self, start: Start) -> Result<u64, Failure> {
        if self.unavailable {
            return Err(Failure::Storage);
        }
        // 首次准入先取得锁并恢复可能由其他进程创建的档案，再落盘begin。
        // required模式仍在真实网络发送前得到可持久化的回执。
        if self.root.is_some() && self._lock.is_none() {
            self.load()?;
        }
        self.prune(true)?;
        if self.records.len() >= self.settings.max_records as usize {
            return Err(Failure::Capacity);
        }
        let id = self.next;
        self.next = id.checked_add(1).ok_or(Failure::Capacity)?;
        let record = Record {
            id,
            started_ms: crate::now_ms(),
            finished_ms: None,
            start,
            outcome: None,
            progress: Progress::default(),
            gap: false,
            retry: None,
            body_parts: 0,
            body_bytes: 0,
            content_gap: false,
        };
        self.persist(&record)?;
        self.records.insert(id, record);
        Ok(id)
    }
    pub fn finish(
        &mut self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> Result<(), Failure> {
        let record = self.records.get_mut(&id).ok_or(Failure::Stale)?;
        if record.finished_ms.is_some() {
            return Ok(());
        }
        record.finished_ms = Some(crate::now_ms());
        record.outcome = Some(outcome);
        record.progress = progress;
        record.gap |= outcome == Outcome::Interrupted;
        if outcome != Outcome::Completed
            && self.settings.capture.enabled
            && self
                .settings
                .capture
                .purposes
                .contains(&record.start.purpose)
        {
            record.content_gap = true;
            record.gap = true;
        }
        let record = record.clone();
        if self.persist(&record).is_err() {
            self.gaps = self.gaps.saturating_add(1);
            self.records.get_mut(&id).expect("record exists").gap = true;
            return Err(Failure::Storage);
        }
        Ok(())
    }
    pub fn page(&mut self, after: u64, limit: u32) -> Result<Page, Failure> {
        self.prune(false)?;
        let records: Vec<_> = self
            .records
            .range((
                std::ops::Bound::Excluded(after),
                std::ops::Bound::Unbounded,
            ))
            .take(limit as usize)
            .map(|(_, record)| record.clone())
            .collect();
        let next = records.last().and_then(|last| {
            self.records
                .keys()
                .any(|id| *id > last.id)
                .then_some(last.id)
        });
        Ok(Page {
            records,
            next,
            gaps: self.gaps,
            evicted: self.evicted,
        })
    }
    pub fn retry(
        &mut self,
        request: u64,
        attempt: u32,
        decision: super::RetryDecision,
    ) -> Result<(), Failure> {
        let record = self
            .records
            .values_mut()
            .rev()
            .find(|record| {
                record.start.correlation.request == Some(request)
                    && record.start.correlation.attempt == attempt
            })
            .ok_or(Failure::Stale)?;
        record.retry = Some(decision);
        let record = record.clone();
        self.persist(&record).inspect_err(|_| {
            self.gaps = self.gaps.saturating_add(1);
        })
    }
    pub fn record(&mut self, id: u64) -> Result<Record, Failure> {
        self.prune(false)?;
        self.records.get(&id).cloned().ok_or(Failure::Stale)
    }
    fn prune(&mut self, admission: bool) -> Result<(), Failure> {
        let now = crate::now_ms();
        let expired: Vec<_> = self
            .records
            .values()
            .filter(|record| {
                record.finished_ms.is_some_and(|time| {
                    now.saturating_sub(time) > self.settings.retention_ms
                })
            })
            .map(|record| record.id)
            .collect();
        for id in expired {
            self.remove(id)?;
        }
        while admission
            && self.records.len() >= self.settings.max_records as usize
        {
            let Some(id) = self
                .records
                .values()
                .find(|record| record.finished_ms.is_some())
                .map(|record| record.id)
            else {
                break;
            };
            self.remove(id)?;
        }
        Ok(())
    }
    fn remove(&mut self, id: u64) -> Result<(), Failure> {
        if let Some(root) = &self.root {
            fs::remove_file(root.join(format!("{id}.json")))
                .map_err(|_| Failure::Storage)?;
            let body = root.join("bodies").join(id.to_string());
            if body.exists() {
                fs::remove_dir_all(body).map_err(|_| Failure::Storage)?;
            }
        }
        self.records.remove(&id);
        self.bodies.retain(|(owner, _), _| *owner != id);
        self.evicted = self.evicted.saturating_add(1);
        Ok(())
    }
    fn persist(&self, record: &Record) -> Result<(), Failure> {
        #[cfg(all(test, target_os = "linux"))]
        if self.fail_full {
            // 故障注入仍走同一write/flush路径，内核/dev/full真实返回ENOSPC。
            let mut file = OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .map_err(|_| Failure::Storage)?;
            let bytes =
                serde_json::to_vec(record).map_err(|_| Failure::Storage)?;
            return flush_record(&mut file, &bytes);
        }
        let Some(root) = &self.root else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(record).map_err(|_| Failure::Storage)?;
        if bytes.len() > 4096 {
            return Err(Failure::InvalidMetadata);
        }
        let temporary = root.join("record.tmp");
        let mut file = private_file(&temporary, true)?;
        flush_record(&mut file, &bytes)?;
        fs::rename(&temporary, root.join(format!("{}.json", record.id)))
            .map_err(|_| Failure::Storage)?;
        #[cfg(unix)]
        File::open(root)
            .and_then(|directory| directory.sync_all())
            .map_err(|_| Failure::Storage)?;
        Ok(())
    }
}
fn flush_record(file: &mut File, bytes: &[u8]) -> Result<(), Failure> {
    file.write_all(bytes).map_err(|_| Failure::Storage)?;
    file.sync_all().map_err(|_| Failure::Storage)
}
fn private_directory(path: &Path) -> Result<(), Failure> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.file_type().is_dir()
    {
        return Err(Failure::Storage);
    }
    fs::create_dir_all(path).map_err(|_| Failure::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|_| Failure::Storage)?;
    }
    Ok(())
}
fn private_file(path: &Path, truncate: bool) -> Result<File, Failure> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.file_type().is_file()
    {
        return Err(Failure::Storage);
    }
    let mut options = OpenOptions::new();
    options
        .create(true)
        .read(true)
        .write(true)
        .truncate(truncate);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|_| Failure::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| Failure::Storage)?;
    }
    Ok(file)
}
