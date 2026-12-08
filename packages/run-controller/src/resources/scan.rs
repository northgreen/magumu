//! 跨采样保留目录游标，避免大树反复只扫描同一前缀。
use super::{
    ResourceSettings,
    sensor::{self, DiskObservation},
};
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

/// 每个共享根唯一的阻塞扫描状态；每批释放blocking线程。
pub(super) struct Cursor {
    roots: Vec<PathBuf>,
    pending: Vec<PathBuf>,
    directories: Vec<std::fs::ReadDir>,
    identities: BTreeSet<(u64, u64)>,
    total: DiskObservation,
    failed: bool,
}
impl Cursor {
    pub fn new(root: PathBuf) -> Self {
        Self::many(vec![root])
    }
    /// 输入已经过可信边缘规范化且去除重叠，inode集合覆盖全部根。
    pub fn many(roots: Vec<PathBuf>) -> Self {
        Self {
            pending: roots.clone(),
            roots,
            directories: vec![],
            identities: BTreeSet::new(),
            total: DiskObservation {
                allocated_bytes: if cfg!(unix) { Some(0) } else { None },
                ..Default::default()
            },
            failed: false,
        }
    }
    /// 单批按条目和墙钟预算推进，返回游标与当前累计事实。
    pub fn step(
        mut self,
        config: &ResourceSettings,
    ) -> (Option<Self>, DiskObservation) {
        let start = Instant::now();
        let mut entries = 0;
        while entries < config.scan_max_entries.get()
            && start.elapsed().as_millis()
                < u128::from(config.scan_max_duration_ms.get())
        {
            let path = if let Some(path) = self.pending.pop() {
                Some(path)
            } else if let Some(directory) = self.directories.last_mut() {
                match directory.next() {
                    Some(Ok(entry)) => Some(entry.path()),
                    Some(Err(_)) => {
                        self.failed = true;
                        entries += 1;
                        continue;
                    }
                    None => {
                        self.directories.pop();
                        continue;
                    }
                }
            } else {
                break;
            };
            entries += 1;
            if let Some(path) = path {
                self.visit(path);
            }
        }
        self.total.entries = self.total.entries.saturating_add(entries);
        self.total.sampled_at_ms = super::now_ms();
        self.total.filesystem_available_bytes =
            sensor::filesystem_available(&self.roots);
        let unfinished =
            !self.pending.is_empty() || !self.directories.is_empty();
        self.total.partial = unfinished || self.failed;
        let output = self.total.clone();
        (unfinished.then_some(self), output)
    }
    fn visit(&mut self, path: PathBuf) {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            self.failed = true;
            return;
        };
        if meta.is_dir() {
            // 长目录只保留迭代器，打开目录数受深度约束。
            if self.directories.len() >= 256 {
                self.failed = true;
                return;
            }
            match std::fs::read_dir(path) {
                Ok(directory) => self.directories.push(directory),
                Err(_) => self.failed = true,
            }
        } else if meta.is_file()
            && (!cfg!(unix) || self.identities.insert(sensor::identity(&meta)))
        {
            self.total.logical_bytes =
                self.total.logical_bytes.saturating_add(meta.len());
            self.total.allocated_bytes = self
                .total
                .allocated_bytes
                .zip(sensor::allocated(&meta))
                .map(|(a, b)| a.saturating_add(b));
        }
    }
}
