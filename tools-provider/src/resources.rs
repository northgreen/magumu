//! 资源观测和中立进程记账；配额准入与Run关联由外围持有。
use crate::{Result as ToolResult, capabilities::Handler};
use composition_compat::{ComponentValue, Result};
use composition_compat::{component_interface, portable::CallContext};
use serde::{Deserialize, Serialize};

/// 受权根扫描事实。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.resource_disk", version = 1)]
pub struct DiskObservation {
    /// 常规文件逻辑长度。
    pub logical_bytes: u64,
    /// 实际分配字节，平台缺少能力时为空。
    pub allocated_bytes: Option<u64>,
    /// 去重文件系统的可用容量。
    pub filesystem_available_bytes: Vec<Option<u64>>,
    /// 访问项数。
    pub entries: u64,
    /// 限额或读取失败导致的部分观测。
    pub partial: bool,
    /// 展示墙钟。
    pub sampled_at_ms: u64,
}

/// 宿主与归属子树分开计量；空值表示能力缺失。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.resource_process", version = 1)]
pub struct ProcessObservation {
    /// 已回收工具累计CPU毫秒。
    pub completed_child_cpu_ms: Option<u64>,
    /// 每个已结束登记进程均取得终态CPU。
    pub child_cpu_complete: bool,
    /// 宿主常驻内存。
    pub host_rss_bytes: Option<u64>,
    /// 宿主累计CPU毫秒。
    pub host_cpu_ms: Option<u64>,
    /// 已归属子树常驻内存。
    pub child_tree_rss_bytes: Option<u64>,
    /// 已归属子树累计CPU毫秒。
    pub child_tree_cpu_ms: Option<u64>,
}

/// 真实spawn后登记，真实reap后核销；身份绑定在签发实例。
pub struct Accounting {
    /// 登记实际子进程。
    pub child: Handler<u32, ()>,
    /// 终态CPU在reap之前采集。
    pub finish: Handler<(u32, Option<u64>), ()>,
}
#[component_interface(
    namespace = "tools",
    name = "accounting",
    version = 1,
    portable
)]
impl Accounting {
    /// 实际spawn回执中的PID。
    pub async fn child(
        &self,
        ctx: CallContext,
        pid: u32,
    ) -> Result<ToolResult<()>> {
        (self.child)(ctx, pid).await
    }
    /// 原Child已经回收后调用；完成后工具结果才交付。
    pub async fn finish(
        &self,
        ctx: CallContext,
        pid: u32,
        cpu_ms: Option<u64>,
    ) -> Result<ToolResult<()>> {
        (self.finish)(ctx, (pid, cpu_ms)).await
    }
}
