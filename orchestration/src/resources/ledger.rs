//! 纯内存预留权威；重复 request 是设置绝对额度，避免重试重复预留。
use super::{
    ResourceSettings,
    sensor::{DiskObservation, ProcessObservation},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// 可信宿主冻结的身份；模型参数中没有这些字段。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "agent.resource_owner", version = 1)]
#[derive(composition_compat::PortableValue)]
pub struct Owner {
    /// 稳定项目身份，由宿主指定。
    pub project: String,
    /// 实际规范工作区。
    #[serde(with = "path_json")]
    pub workspace: crate::protocol::PathValue,
    /// 执行 agent。
    pub agent: crate::Id,
    /// 实际 task。
    pub task: crate::Id,
    /// 实际 Run。
    pub run: crate::Id,
    /// 任务租约版本。
    pub lease: u64,
}
mod path_json {
    use crate::protocol::PathValue;
    use serde::{Deserialize, Serialize};
    /// 将 PathValue 序列化为平台路径。
    pub fn serialize<S: serde::Serializer>(
        value: &PathValue,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let path: std::path::PathBuf = value
            .clone()
            .try_into()
            .map_err(serde::ser::Error::custom)?;
        path.serialize(serializer)
    }
    /// 从平台路径解码 PathValue。
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathValue, D::Error> {
        Ok(std::path::PathBuf::deserialize(deserializer)?.into())
    }
}
/// 可解释的资源失败，作为组件内层业务错误返回。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "agent.resource_error", version = 1)]
#[derive(composition_compat::PortableValue)]
pub enum ResourceError {
    /// 根或配置无效。
    Invalid,
    /// scope 已释放或真实执行租约失效。
    Released,
    /// 单申请超过固定硬上限。
    RequestLimit,
    /// 所有 agent 的预留和超过全局硬上限。
    Overbooked,
    /// 文件系统可用容量低于安全保底。
    DiskLow,
    /// 扫描或容量传感器缺少足够事实。
    ObservationUnknown,
    /// 工作区总量已经达到硬配置上限。
    WorkspaceLimit,
}
/// scope 状态，包含批准量和实际共享事实，永远分开预留与物理空闲。
#[derive(
    Clone, Debug, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[component_value(name = "agent.resource_status", version = 1)]
#[derive(composition_compat::PortableValue)]
pub struct Status {
    /// 所有获准监测根的物理去重总量，含外置共享target和启动基线。
    pub global_disk: DiskObservation,
    /// 全局获准监测根的完整基线；根集合变化时重新建立。
    pub global_baseline_bytes: Option<u64>,
    /// 当前任务累计CPU秒目标，与核心当量和并发目标分别报告。
    pub cpu_seconds: u64,
    /// 当前任务核心当量目标，本期为合作式提示。
    pub cpu_cores: u64,
    /// 当前任务并发目标，本期为合作式提示。
    pub concurrency: u64,
    /// 应用级共享RSS提醒目标，禁止表述为agent独占内存。
    pub host_memory_target_bytes: u64,
    /// 冻结执行身份。
    pub owner: Owner,
    /// 活动新增磁盘申请；release 后归零。
    pub reserved_disk_bytes: u64,
    /// 当前全局活动预留总量。
    pub global_reserved_disk_bytes: u64,
    /// 全局硬上限。
    pub global_disk_bytes: u64,
    /// 启动完整扫描的实际分配字节；基线缺失时为空。
    pub baseline_bytes: Option<u64>,
    /// 工作区共享新增量；共享宿主写入无法精确归因到某个 agent。
    pub workspace_added_bytes: Option<u64>,
    /// 根共享实际总量，含 target 和已有数据。
    pub disk: DiskObservation,
    /// 宿主共享进程与已归属子树事实。
    pub process: ProcessObservation,
    /// 超过采样间隔或最近扫描尚未完成。
    pub stale: bool,
    /// 预算或告警修订号。
    pub revision: u64,
    /// 当前磁盘额度告警是否仍存在。
    pub alerted: bool,
    /// 已释放预留；目录实际占用仍保留。
    pub released: bool,
}
pub(super) struct Claim {
    /// 申请的 CPU 秒目标。
    pub cpu_seconds: u64,
    /// 申请的核心当量目标；当前为合作式提示。
    pub cpu_cores: u64,
    /// 申请的并发目标；当前为合作式提示。
    pub concurrency: u64,
    /// 申请的共享 RSS 提醒目标。
    pub memory_bytes: u64,
    /// 已完成子进程的 CPU 毫秒观测。
    pub completed_cpu_ms: Option<u64>,
    /// CPU 观测是否完整。
    pub cpu_complete: bool,
    /// 参与采样的子进程根。
    pub children: Vec<super::process::ProcessRoot>,
    /// 最近一次进程观测。
    pub process: ProcessObservation,
    /// 冻结的执行身份。
    pub owner: Owner,
    /// 申请对应的工作区根。
    pub root: PathBuf,
    /// 当前预留的磁盘字节数。
    pub reserved: u64,
    /// 最近批准的磁盘额度，同时作为增量告警阈值。
    pub approved: u64,
    /// 预留已释放；目录实际占用仍保留。
    pub released: bool,
    /// 当前磁盘额度告警是否仍存在。
    pub alerted: bool,
    /// 最近一次告警时间，用于冷却。
    pub last_alert_ms: Option<u64>,
    /// 额度或告警状态修订号。
    pub revision: u64,
    /// 保留的状态交付修订号。
    pub delivered_revision: u64,
}
#[derive(Default)]
pub(super) struct RootSample {
    /// 最近一次采样时间（毫秒）。
    pub updated_at_ms: u64,
    /// 增量扫描游标。
    pub cursor: Option<super::scan::Cursor>,
    /// 根建立时的分配字节基线。
    pub baseline: Option<u64>,
    /// 最近一次磁盘观测。
    pub disk: DiskObservation,
}
pub(super) struct Ledger {
    pub sessions: super::session_ledger::Sessions,
    pub session_sampling: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub session_cancel: tokio_util::sync::CancellationToken,
    /// 全局共享根样本。
    pub global: RootSample,
    /// 非重叠的监测根集合。
    pub roots: Vec<PathBuf>,
    /// 资源预算配置。
    pub config: ResourceSettings,
    /// 按 Run 保存的额度与观测。
    pub claims: BTreeMap<crate::Id, Claim>,
    /// 按根保存的采样状态。
    pub samples: BTreeMap<PathBuf, RootSample>,
}
impl Ledger {
    /// 创建空账本；调用方随后登记根与 Run 额度。
    pub fn new(config: ResourceSettings) -> Self {
        Self {
            sessions: Default::default(),
            session_sampling: Default::default(),
            session_cancel: Default::default(),
            global: Default::default(),
            roots: vec![],
            config,
            claims: BTreeMap::new(),
            samples: BTreeMap::new(),
        }
    }
    /// 当前所有 claim 的活动预留总量。
    pub fn total(&self) -> u64 {
        self.claims.values().map(|c| c.reserved).sum()
    }
    /// 一次登记实际工作区与可信共享根，根集合变化只失效全局派生基线。
    pub fn refresh_roots(&mut self) {
        let roots = self
            .samples
            .keys()
            .cloned()
            .chain(self.config.shared_roots.iter().cloned())
            .collect();
        let roots = super::sensor::nonoverlapping(roots);
        if roots != self.roots {
            self.roots = roots;
            self.global = Default::default();
        }
    }
    /// 设置某 Run 的绝对磁盘额度；提高额度前先核验容量。
    pub fn request(
        &mut self,
        run: crate::Id,
        bytes: u64,
    ) -> Result<Status, ResourceError> {
        if bytes == 0 {
            return Err(ResourceError::Invalid);
        }
        if bytes > self.config.request_disk_max_bytes.get() {
            return Err(ResourceError::RequestLimit);
        }
        let claim = self.claims.get(&run).ok_or(ResourceError::Released)?;
        if claim.released {
            return Err(ResourceError::Released);
        }
        let total = self.total().saturating_sub(claim.reserved);
        if total
            .checked_add(bytes)
            .is_none_or(|n| n > self.config.global_disk_bytes.get())
        {
            return Err(ResourceError::Overbooked);
        }
        if bytes > claim.reserved && claim.reserved > 0 {
            self.admit(run)?;
        }
        let claim = self.claims.get_mut(&run).ok_or(ResourceError::Released)?;
        if claim.reserved != bytes {
            claim.reserved = bytes;
            claim.approved = bytes;
            claim.revision += 1;
        }
        self.status(run)
    }
    /// 核验磁盘保底、工作区上限与观测完整性，不改变预留。
    pub fn admit(&self, run: crate::Id) -> Result<(), ResourceError> {
        let claim = self.claims.get(&run).ok_or(ResourceError::Released)?;
        if claim.released {
            return Err(ResourceError::Released);
        }
        let sample = self
            .samples
            .get(&claim.root)
            .ok_or(ResourceError::ObservationUnknown)?;
        if sample
            .disk
            .filesystem_available_bytes
            .iter()
            .flatten()
            .any(|n| *n < self.config.filesystem_floor_bytes.get())
        {
            return Err(ResourceError::DiskLow);
        }
        if self
            .global
            .disk
            .filesystem_available_bytes
            .iter()
            .flatten()
            .any(|n| *n < self.config.filesystem_floor_bytes.get())
        {
            return Err(ResourceError::DiskLow);
        }
        if sample.disk.filesystem_available_bytes.is_empty()
            || sample
                .disk
                .filesystem_available_bytes
                .iter()
                .any(Option::is_none)
            || self
                .global
                .disk
                .filesystem_available_bytes
                .iter()
                .any(Option::is_none)
        {
            return Err(ResourceError::ObservationUnknown);
        }
        if sample
            .disk
            .allocated_bytes
            .is_some_and(|n| n >= self.config.workspace_total_bytes.get())
        {
            return Err(ResourceError::WorkspaceLimit);
        }
        Ok(())
    }
    /// 释放某 Run 的预留，保留已观测的目录事实。
    pub fn release(&mut self, run: crate::Id) -> Result<Status, ResourceError> {
        self.sessions.release(run);
        let claim = self.claims.get_mut(&run).ok_or(ResourceError::Released)?;
        if !claim.released {
            claim.reserved = 0;
            claim.released = true;
            claim.revision += 1;
        }
        self.status(run)
    }
    /// 返回某 Run 的可解释资源状态。
    pub fn status(&self, run: crate::Id) -> Result<Status, ResourceError> {
        let claim = self.claims.get(&run).ok_or(ResourceError::Released)?;
        let sample = self
            .samples
            .get(&claim.root)
            .ok_or(ResourceError::ObservationUnknown)?;
        let mut process = claim.process.clone();
        self.sessions.project(run, &mut process);
        Ok(Status {
            global_disk: self.global.disk.clone(),
            global_baseline_bytes: self.global.baseline,
            cpu_seconds: claim.cpu_seconds,
            cpu_cores: claim.cpu_cores,
            concurrency: claim.concurrency,
            host_memory_target_bytes: claim.memory_bytes,
            owner: claim.owner.clone(),
            reserved_disk_bytes: claim.reserved,
            global_reserved_disk_bytes: self.total(),
            global_disk_bytes: self.config.global_disk_bytes.get(),
            baseline_bytes: sample.baseline,
            workspace_added_bytes: sample
                .disk
                .allocated_bytes
                .zip(sample.baseline)
                .map(|(total, base)| total.saturating_sub(base)),
            disk: sample.disk.clone(),
            process,
            stale: sample.disk.partial
                || super::now_ms().saturating_sub(sample.disk.sampled_at_ms)
                    > self.config.scan_interval_ms.get(),
            revision: claim.revision,
            alerted: claim.alerted,
            released: claim.released,
        })
    }
    /// 阈值边沿加冷却，恢复至滞回线后才允许后续再次提醒。
    pub fn alerts(&mut self, target: crate::Id) -> Vec<(crate::Id, u64, bool)> {
        let now = super::now_ms();
        let mut events = vec![];
        for (run, claim) in &mut self.claims {
            if *run != target {
                continue;
            }
            let Some(sample) = self.samples.get(&claim.root) else {
                continue;
            };
            let added = sample
                .disk
                .allocated_bytes
                .zip(sample.baseline)
                .map(|(n, base)| n.saturating_sub(base));
            let shared_added = self
                .global
                .disk
                .allocated_bytes
                .zip(self.global.baseline)
                .map(|(n, base)| n.saturating_sub(base));
            let added = match (added, shared_added) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (value, None) | (None, value) => value,
            };
            let low = sample
                .disk
                .filesystem_available_bytes
                .iter()
                .flatten()
                .chain(
                    self.global
                        .disk
                        .filesystem_available_bytes
                        .iter()
                        .flatten(),
                )
                .any(|n| *n < self.config.filesystem_floor_bytes.get());
            let memory = claim
                .process
                .host_rss_bytes
                .is_some_and(|n| n >= claim.memory_bytes);
            let cpu = claim
                .process
                .child_tree_cpu_ms
                .is_some_and(|n| n >= claim.cpu_seconds.saturating_mul(1000));
            let reached = low
                || memory
                || cpu
                || added.is_some_and(|n| n >= claim.approved);
            let recovered =
                !low && !memory
                    && !cpu
                    && added.is_some_and(|n| {
                        n <= claim.approved.saturating_mul(u64::from(
                            self.config.recovery_percent,
                        )) / 100
                    });
            let cooled = claim.last_alert_ms.is_none_or(|last| {
                now.saturating_sub(last) >= self.config.alert_cooldown_ms.get()
            });
            if (!claim.alerted && reached && cooled)
                || (claim.alerted && recovered)
            {
                claim.alerted = !claim.alerted;
                claim.revision += 1;
                if claim.alerted {
                    claim.last_alert_ms = Some(now);
                }
                events.push((*run, claim.revision, claim.alerted));
            }
        }
        events
    }
}
