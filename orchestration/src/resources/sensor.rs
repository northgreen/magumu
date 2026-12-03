//! 有界磁盘扫描和平台传感器；仅在 blocking 池运行。
use super::config::ResourceSettings;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

/// 同一批规范根的磁盘事实；未知容量保留 None。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.resource_disk", version = 1)]
pub struct DiskObservation {
    /// 常规文件逻辑长度，包括稀疏文件空洞。
    pub logical_bytes: u64,
    /// 常规文件实际分配字节；平台缺少能力时为 None。
    pub allocated_bytes: Option<u64>,
    /// 每个不同文件系统的可用容量，路径从公开结果中移除。
    pub filesystem_available_bytes: Vec<Option<u64>>,
    /// 本批访问项数，包含目录与跳过的特殊文件。
    pub entries: u64,
    /// 遇到时间、项数、读错误或平台文件身份缺失。
    pub partial: bool,
    /// 采样墙钟时间，仅用于展示。
    pub sampled_at_ms: u64,
}
/// 宿主事实与归属工具进程树事实分开；空值代表能力缺失。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.resource_process", version = 1)]
pub struct ProcessObservation {
    /// 已回收工具的累计CPU毫秒，来自回收前的内核终态事实。
    pub completed_child_cpu_ms: Option<u64>,
    /// 所有已结束登记进程均取得终态CPU；平台缺能力时为false。
    pub child_cpu_complete: bool,
    /// 应用进程常驻内存，包含所有 agent 的共享分配。
    pub host_rss_bytes: Option<u64>,
    /// 应用累计 CPU 毫秒，包含所有 agent。
    pub host_cpu_ms: Option<u64>,
    /// 尚未登记可归属子进程时为空，禁止用零伪造观测。
    pub child_tree_rss_bytes: Option<u64>,
    /// 可归属子树累计 CPU 毫秒；缺少归属事实时为空。
    pub child_tree_cpu_ms: Option<u64>,
}
/// 规范化根并去除重叠；调用方必须先授予这些根。
pub fn canonical_roots(roots: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    let roots = roots
        .iter()
        .map(std::fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(nonoverlapping(roots))
}
/// 合并已规范根；共享根和工作区根由同一函数去除重叠。
pub(super) fn nonoverlapping(mut roots: Vec<PathBuf>) -> Vec<PathBuf> {
    roots.sort();
    roots.dedup();
    let mut unique: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !unique.iter().any(|parent| root.starts_with(parent)) {
            unique.push(root);
        }
    }
    unique
}
/// 扫描已授权规范根；全局一次去重硬链接，目录项永远逐个读取。
pub fn scan(roots: &[PathBuf], config: &ResourceSettings) -> DiskObservation {
    let started = Instant::now();
    let mut output = DiskObservation {
        allocated_bytes: if cfg!(unix) { Some(0) } else { None },
        sampled_at_ms: super::now_ms(),
        ..Default::default()
    };
    let mut stack = roots.to_vec();
    let mut files = BTreeSet::new();
    let mut devices = BTreeSet::new();
    for root in roots {
        if let Ok(meta) = std::fs::symlink_metadata(root) {
            if devices.insert(identity(&meta).0) {
                output.filesystem_available_bytes.push(available(root));
            }
        } else {
            output.partial = true;
        }
    }
    while let Some(path) = stack.pop() {
        if exhausted(&output, started, config) {
            output.partial = true;
            break;
        }
        output.entries += 1;
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            output.partial = true;
            continue;
        };
        if meta.is_file() && (!cfg!(unix) || files.insert(identity(&meta))) {
            output.logical_bytes =
                output.logical_bytes.saturating_add(meta.len());
            output.allocated_bytes = output
                .allocated_bytes
                .zip(allocated(&meta))
                .map(|(a, b)| a.saturating_add(b));
        } else if meta.is_dir() {
            read_directory(path, &mut stack, &mut output, started, config);
        }
    }
    output
}
fn exhausted(
    out: &DiskObservation,
    start: Instant,
    cfg: &ResourceSettings,
) -> bool {
    out.entries >= cfg.scan_max_entries.get()
        || start.elapsed().as_millis()
            >= u128::from(cfg.scan_max_duration_ms.get())
}
fn read_directory(
    path: PathBuf,
    stack: &mut Vec<PathBuf>,
    out: &mut DiskObservation,
    start: Instant,
    cfg: &ResourceSettings,
) {
    let Ok(directory) = std::fs::read_dir(path) else {
        out.partial = true;
        return;
    };
    for entry in directory {
        if exhausted(out, start, cfg)
            || stack.len() as u64 >= cfg.scan_max_entries.get()
        {
            out.partial = true;
            return;
        }
        // 排队本身也计开销，避免一个百万项目录先耗尽内存。
        out.entries += 1;
        match entry {
            Ok(entry) => stack.push(entry.path()),
            Err(_) => out.partial = true,
        }
    }
}
#[cfg(unix)]
pub(super) fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}
#[cfg(not(unix))]
pub(super) fn identity(_: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}
#[cfg(unix)]
pub(super) fn allocated(meta: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.blocks().saturating_mul(512))
}
#[cfg(not(unix))]
pub(super) fn allocated(_: &std::fs::Metadata) -> Option<u64> {
    None
}
#[cfg(unix)]
fn available(path: &std::path::Path) -> Option<u64> {
    nix::sys::statvfs::statvfs(path)
        .ok()
        .map(|s| s.blocks_available().saturating_mul(s.fragment_size()))
}
#[cfg(not(unix))]
fn available(_: &std::path::Path) -> Option<u64> {
    None
}
/// 工作区与系统临时目录所在挂载分别检查保底，避免仅观察主盘。
pub(super) fn filesystem_available(roots: &[PathBuf]) -> Vec<Option<u64>> {
    let mut devices = BTreeSet::new();
    let mut result = vec![];
    for path in roots
        .iter()
        .cloned()
        .chain(std::iter::once(std::env::temp_dir()))
    {
        match std::fs::metadata(&path) {
            Ok(meta) if devices.insert(identity(&meta).0) => {
                result.push(available(&path))
            }
            Err(_) => result.push(None),
            _ => {}
        }
    }
    result
}
/// Linux 通过 proc 读取实际宿主事实，其余平台明确留空。
pub fn process() -> ProcessObservation {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok();
        let rss = status
            .as_deref()
            .and_then(|s| {
                s.lines().find_map(|line| line.strip_prefix("VmRSS:"))
            })
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<u64>().ok())
            .and_then(|n| n.checked_mul(1024));
        let ticks = nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK)
            .ok()
            .flatten()
            .and_then(|n| u64::try_from(n).ok());
        let stat = std::fs::read_to_string("/proc/self/stat").ok();
        let cpu = stat.as_deref().and_then(|s| s.rsplit_once(')')).and_then(
            |(_, fields)| {
                let values: Vec<_> = fields.split_whitespace().collect();
                let user = values.get(11)?.parse::<u64>().ok()?;
                let system = values.get(12)?.parse::<u64>().ok()?;
                user.checked_add(system)?
                    .checked_mul(1000)?
                    .checked_div(ticks?)
            },
        );
        ProcessObservation {
            host_rss_bytes: rss,
            host_cpu_ms: cpu,
            ..Default::default()
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        ProcessObservation::default()
    }
}
