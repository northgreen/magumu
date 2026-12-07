//! 资源申请与观测的公开数据。
use serde::{Deserialize, Serialize};
mod sensor;
pub use sensor::{DiskObservation, ProcessObservation};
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
/// 模型可提出的绝对额度与合作式CPU/内存目标；没有主体或根路径参数。
#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "agent.resource_allocation", version = 1)]
pub struct Allocation {
    /// 新增磁盘绝对字节量，正整数。
    pub disk_bytes: u64,
    /// 累计CPU秒目标，正整数；省略沿用当前目标。
    pub cpu_seconds: Option<u64>,
    /// 核心当量目标，正整数，独立于累计秒。
    pub cpu_cores: Option<u64>,
    /// 并发目标，正整数，当前为合作式提示。
    pub concurrency: Option<u64>,
    /// 内存意图字节量，正整数；共享宿主观测仍按应用报告。
    pub memory_bytes: Option<u64>,
}
