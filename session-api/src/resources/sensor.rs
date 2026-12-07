//! 磁盘与进程的可移植观测值。
use serde::{Deserialize, Serialize};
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
