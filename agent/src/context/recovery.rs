//! 稳定来源和投影账本。原文归 Session/Journal；这里仅保存身份及可重建视图。
//! 调用者必须在 Journal 确认后传入 durable_messages，不能把内存追加当落盘。
mod archive;
mod historian;
mod projection;
mod protection;

use crate::{Id, Message, Session};
use composition_compat::ComponentValue;
pub use historian::*;
pub use protection::ProjectionProtection;
use serde::{Deserialize, Serialize};

/// 显式项目域，不以路径字符串自动扩大历史读取授权。
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.project_identity", version = 1)]
pub struct ProjectIdentity {
    /// 宿主冻结的持久域身份，不是授权令牌
    pub id: String,
}
impl ProjectIdentity {
    /// 每个新会话的持久来源域，避免新Journal重新从message=1产生碰撞。
    /// 时间和进程序列只用于唯一性，不参与授权判定。
    pub fn session_workspace(root: &std::path::Path) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            id: format!(
                "{}:{}:{nanos}:{}",
                Self::workspace(root).id,
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ),
        }
    }
    /// 原始历史的默认worktree域；项目知识的共享范围由宿主显式选择。
    /// 身份散列只用于定位；权限校验与原始路径披露由宿主另行控制。
    pub fn workspace(root: &std::path::Path) -> Self {
        let digest = root
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            });
        Self {
            id: format!("workspace:{digest:016x}"),
        }
    }
}

/// ordinal 仅供显示；message 是持久化分配的身份，part/call 精确定位重复正文。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_ref", version = 1)]
pub struct SourceRef {
    /// 项目来源域
    pub project: ProjectIdentity,
    /// 原文 Session ID
    pub session: Id,
    /// 持久分配且单调的消息身份，不是数组位置
    pub message: u64,
    /// 恢复的消息分部
    pub part: SourcePart,
    /// 工具结果关联的稳定调用锚点
    pub call: Option<SourceCall>,
    /// 对原始消息编码计算的摘要值
    pub digest: u64,
}

/// 供应商call_id不是身份；owner+slot在一个稳定Message内唯一。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_call", version = 1)]
pub struct SourceCall {
    /// 声明该调用的稳定消息身份
    pub owner: u64,
    /// 调用在 owner.calls 内的位置
    pub slot: usize,
    /// 供应商原始 ID，仅辅助配对，不作为稳定身份
    pub provider_id: String,
}

/// 来源分页的精确分部，不能以单个调用回收整批协议弧
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_part", version = 1)]
pub enum SourcePart {
    /// 完整 Message 编码
    Message,
    /// 原始正文
    Content,
    /// 指定调用编码
    Call {
        /// Message.calls 中的位置
        slot: usize,
    },
}

/// 持久来源身份到不可变原始数组位置的映射
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_entry", version = 1)]
pub struct SourceEntry {
    /// 用于精确恢复的来源锚点
    pub reference: SourceRef,
    /// 此坐标只用于访问不可变原文数组，不能由模型传入替代身份。
    pub ordinal: usize,
}

/// 原文恢复及投影提交的明确错误，不把预算省略误报为授权拒绝
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.recovery_error", version = 1)]
pub enum RecoveryError {
    /// 来源已有删除墓碑，不可展开或用于生成
    SourceDeleted,
    /// 来源身份、消息或调用分部不存在
    MissingSource,
    /// 原文、摘要值或调用锚点已改变
    SourceChanged,
    /// 字符偏移、页大小、范围或分部不合法
    InvalidPage,
    /// 原文尚未通过 Journal 确认
    NotDurable,
    /// Historian 工作代次失效
    InvalidLease,
    /// 摘要来源、层级或工具弧不闭合
    InvalidSummary,
    /// 摘要正文或层预算越界
    BudgetExceeded,
}
/// 恢复业务结果，组件传输错误仍由外层 compat::Result 承载
pub type RecoveryResult<T> = std::result::Result<T, RecoveryError>;

/// 回收操作账本状态；Pending 不代表输入 token 已减少
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.projection_status", version = 1)]
pub enum ProjectionStatus {
    /// 等待持久化与保护边界允许应用
    Pending,
    /// 已在某次投影修订生效
    Applied {
        /// 生效的投影修订
        revision: u64,
    },
    /// 来源失效导致拒绝
    Rejected {
        /// 可检查的拒绝原因
        error: RecoveryError,
    },
}

/// 一项来源退出模型视图的请求；不会物理删除原文
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.projection_operation", version = 1)]
pub struct ProjectionOperation {
    /// 会话内单调分配的操作 ID
    pub id: u64,
    /// 精确来源身份
    pub source: SourceRef,
    /// 请求时的上下文修订
    pub requested_revision: u64,
    /// 排队、应用或拒绝状态
    pub status: ProjectionStatus,
}

/// 投影观测；内容量估算和真实模型输入计数分开记录
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.projection_stats", version = 1)]
pub struct ProjectionStats {
    /// 以下内容量使用UTF-8字节保守计数，不是供应商账单usage。
    pub original_tokens: usize,
    /// 当前恢复/窗口/完整工具弧保护的内容量
    pub protected_tokens: usize,
    /// 尚未应用的请求内容量
    pub pending_tokens: usize,
    /// 已退出投影的内容量，不等于实际净省 token
    pub applied_tokens: usize,
    /// 实际project返回的输入计数（取宿主保守值与提供者计数较大值）。
    pub measured_input_tokens: usize,
    /// 本轮真实输入硬预算
    pub input_budget_tokens: usize,
    /// 对应投影修订
    pub revision: u64,
    /// 可信宿主提供的本次重建原因
    pub rebuild_reason: String,
}

/// 可持久化的派生视图账本；原始正文仍由 Session/Journal 持有
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.recovery_state", version = 3)]
pub struct RecoveryState {
    /// 最近提交请求的工具来源修订，用于解释缓存前缀失效。
    #[serde(default)]
    pub tool_selection: crate::capability::Selection,
    /// 最近一次提交的物化代次，显式清空投影也不复用旧代次。
    #[serde(default)]
    pub materialization_epoch: u64,
    /// 已物化的模型投影；原文独立保留，旧历史缺失时首次请求重新物化。
    #[serde(default)]
    pub materialized: Option<super::ContextMaterialization>,
    /// 已删除稳定消息身份，覆盖摘要/恢复/检索各路径
    #[serde(default)]
    pub deleted_sources: Vec<u64>,
    /// 已消费的知识维护 handoff 身份，避免重启重复发布
    #[serde(default)]
    pub knowledge_publications: Vec<String>,
    /// 当前来源域
    pub project: ProjectIdentity,
    /// 按原始 ordinal 排列的稳定来源映射
    pub sources: Vec<SourceEntry>,
    /// 最近分配的消息身份
    pub next_message: u64,
    /// 回收请求及其发布结果
    pub operations: Vec<ProjectionOperation>,
    /// 最近分配的回收操作 ID
    pub next_operation: u64,
    /// 当前派生视图修订
    pub revision: u64,
    /// 恢复正文至少经过一次成功请求提交后才能重新回收。
    pub restored: Vec<u64>,
    /// 最近一次重建观测
    pub stats: ProjectionStats,
    /// 已验证的分层摘要
    pub compartments: Vec<Compartment>,
    /// 当前 Historian 工作代次；显式 rebuild 使旧工作失效
    pub historian_generation: u64,
}

/// 一个来源分部的 Unicode 标量分页，不按 UTF-8 字节截断
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_page", version = 1)]
pub struct SourcePage {
    /// 本页的稳定来源锚点
    pub source: SourceRef,
    /// 原始数组坐标，仅供显示
    pub ordinal: usize,
    /// 本页正文
    pub text: String,
    /// 起始字符偏移
    pub offset: usize,
    /// 尚未读完时的下一字符偏移
    pub next_offset: Option<usize>,
    /// 整个来源分部的字符数
    pub total_chars: usize,
}

/// 跨消息且共用一份字符预算的恢复结果
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.source_range_page", version = 1)]
pub struct SourceRangePage {
    /// 本次已读取的各消息页
    pub pages: Vec<SourcePage>,
    /// 尚未消费的稳定来源
    pub next_source: Option<SourceRef>,
    /// next_source 内的续页字符偏移
    pub next_offset: usize,
}

/// 本地已退出投影历史的字面命中；全文仍须按稳定来源展开
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.history_hit", version = 1)]
pub struct HistoryHit {
    /// 精确展开锚点
    pub source: SourceRef,
    /// 原始消息位置，仅供显示
    pub ordinal: usize,
    /// 最多 256 字符的原始正文预览
    pub preview: String,
}

/// 安装/恢复时登记尚未分配身份的追加消息；已有身份的原文不能被改写。
pub fn synchronize(session: &mut Session) -> RecoveryResult<()> {
    session.recovery.synchronize(session.id, &session.messages)
}

fn message_digest(message: &Message) -> u64 {
    super::digest(std::slice::from_ref(message))
}
