//! 资源准入配置；整数单位与有效区间由同一声明导出。
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

/// 合作式资源预算；额度用于提醒与准入，尚未实施操作系统沙箱。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceSettings {
    /// 可信宿主额外监测的共享根，使用绝对路径，最多十六项。
    /// 适用于外置共享target；模型工具没有修改此名单的能力。
    #[schemars(schema_with = "shared_roots_schema")]
    pub shared_roots: Vec<std::path::PathBuf>,
    /// 每任务默认新增磁盘申请，单位字节，正整数。
    #[schemars(extend("examples" = [1073741824]))]
    pub task_disk_bytes: NonZeroU64,
    /// 单任务获准新增磁盘上限，单位字节；人工批准也受此限制。
    #[schemars(extend("examples" = [4294967296u64]))]
    pub request_disk_max_bytes: NonZeroU64,
    /// 全应用所有活动任务的新增磁盘预留总上限，单位字节。
    #[schemars(extend("examples" = [8589934592u64]))]
    pub global_disk_bytes: NonZeroU64,
    /// 每工作区常规文件实际分配总量上限，单位字节，包含启动基线。
    #[schemars(extend("examples" = [107374182400u64]))]
    pub workspace_total_bytes: NonZeroU64,
    /// 各监测根所在文件系统可用空间保底，默认十 GiB，单位字节。
    #[schemars(extend("examples" = [10737418240u64]))]
    pub filesystem_floor_bytes: NonZeroU64,
    /// 每次扫描访问的最大目录项数，目录及特殊项均计数。
    #[schemars(range(max = 1000000))]
    pub scan_max_entries: NonZeroU64,
    /// 每次目录扫描的最大墙钟时长，正整数毫秒。
    #[schemars(range(max = 10000))]
    pub scan_max_duration_ms: NonZeroU64,
    /// 同一组共享监测根的最低扫描间隔，正整数毫秒。
    #[schemars(range(min = 100, max = 3600000))]
    pub scan_interval_ms: NonZeroU64,
    /// 同一资源告警再次触发的最低冷却时间，单位毫秒。
    pub alert_cooldown_ms: NonZeroU64,
    /// 解除磁盘告警的额度百分比，范围一至九十九。
    #[schemars(range(min = 1, max = 99))]
    pub recovery_percent: u8,
    /// 每任务累计 CPU 秒目标，正整数；未知平台保留空观测。
    #[schemars(extend("examples" = [600]))]
    pub task_cpu_seconds: NonZeroU64,
    /// 每任务核心当量目标，正整数；与累计 CPU 秒独立。
    #[schemars(extend("examples" = [2]))]
    pub task_cpu_cores: NonZeroU64,
    /// 每任务并发目标，正整数；本期仅报告和提醒。
    #[schemars(extend("examples" = [4]))]
    pub task_concurrency: NonZeroU64,
    /// 应用进程常驻内存提醒目标，正整数字节；共享宿主按应用汇总。
    #[schemars(extend("examples" = [4294967296u64]))]
    pub host_memory_bytes: NonZeroU64,
}
fn shared_roots_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let pattern = if cfg!(windows) {
        r"^(?:[A-Za-z]:[\\/]|\\\\)"
    } else {
        "^/"
    };
    schemars::Schema::try_from(serde_json::json!({
        "type": "array", "maxItems": 16, "default": [],
        "items": {"type": "string", "pattern": pattern,
            "description": "当前平台的绝对共享目录路径，由可信宿主配置"}
    }))
    .expect("固定共享根Schema有效")
}
impl Default for ResourceSettings {
    fn default() -> Self {
        let n = |value| NonZeroU64::new(value).expect("固定正整数");
        Self {
            shared_roots: vec![],
            task_disk_bytes: n(1 << 30),
            request_disk_max_bytes: n(4 << 30),
            global_disk_bytes: n(8 << 30),
            workspace_total_bytes: n(100 << 30),
            filesystem_floor_bytes: n(10 << 30),
            scan_max_entries: n(100_000),
            scan_max_duration_ms: n(100),
            scan_interval_ms: n(2000),
            alert_cooldown_ms: n(30_000),
            recovery_percent: 80,
            task_cpu_seconds: n(600),
            task_cpu_cores: n(2),
            task_concurrency: n(4),
            host_memory_bytes: n(4 << 30),
        }
    }
}
impl ResourceSettings {
    /// 配置期核对交叉字段与扫描开销界限。
    pub fn validate(&self) -> crate::Result<()> {
        if self.shared_roots.len() > 16
            || self.shared_roots.iter().any(|path| !path.is_absolute())
        {
            return Err(crate::Error::Configuration(
                "resources.shared_roots须为至多十六项绝对路径".into(),
            ));
        }
        if self.task_disk_bytes > self.request_disk_max_bytes
            || self.request_disk_max_bytes > self.global_disk_bytes
            || self.scan_max_entries.get() > 1_000_000
            || self.scan_max_duration_ms.get() > 10_000
            || !(100..=3_600_000).contains(&self.scan_interval_ms.get())
            || !(1..=99).contains(&self.recovery_percent)
        {
            return Err(crate::Error::Configuration(
                "resources：额度顺序或扫描界限无效".into(),
            ));
        }
        Ok(())
    }
}
