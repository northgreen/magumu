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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.project_identity", version = 1)]
pub struct ProjectIdentity {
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
    /// 身份散列不授予权限，也不向模型披露原始路径。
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_ref", version = 1)]
pub struct SourceRef {
    pub project: ProjectIdentity,
    pub session: Id,
    pub message: u64,
    pub part: SourcePart,
    pub call: Option<SourceCall>,
    pub digest: u64,
}

/// 供应商call_id不是身份；owner+slot在一个稳定Message内唯一。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_call", version = 1)]
pub struct SourceCall {
    pub owner: u64,
    pub slot: usize,
    pub provider_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_part", version = 1)]
pub enum SourcePart {
    Message,
    Content,
    Call { slot: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_entry", version = 1)]
pub struct SourceEntry {
    pub reference: SourceRef,
    /// 此坐标只用于访问不可变原文数组，不能由模型传入替代身份。
    pub ordinal: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.recovery_error", version = 1)]
pub enum RecoveryError {
    SourceDeleted,
    MissingSource,
    SourceChanged,
    InvalidPage,
    NotDurable,
    InvalidLease,
    InvalidSummary,
    BudgetExceeded,
}
pub type RecoveryResult<T> = std::result::Result<T, RecoveryError>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.projection_status", version = 1)]
pub enum ProjectionStatus {
    Pending,
    Applied { revision: u64 },
    Rejected { error: RecoveryError },
}

#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.projection_operation", version = 1)]
pub struct ProjectionOperation {
    pub id: u64,
    pub source: SourceRef,
    pub requested_revision: u64,
    pub status: ProjectionStatus,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.projection_stats", version = 1)]
pub struct ProjectionStats {
    /// 以下内容量使用UTF-8字节保守计数，不是供应商账单usage。
    pub original_tokens: usize,
    pub protected_tokens: usize,
    pub pending_tokens: usize,
    pub applied_tokens: usize,
    /// 实际project返回的输入计数（取宿主保守值与提供者计数较大值）。
    pub measured_input_tokens: usize,
    pub input_budget_tokens: usize,
    pub revision: u64,
    pub rebuild_reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.recovery_state", version = 1)]
pub struct RecoveryState {
    #[serde(default)]
    pub deleted_sources: Vec<u64>,
    #[serde(default)]
    pub knowledge_publications: Vec<String>,
    pub project: ProjectIdentity,
    pub sources: Vec<SourceEntry>,
    pub next_message: u64,
    pub operations: Vec<ProjectionOperation>,
    pub next_operation: u64,
    pub revision: u64,
    /// 恢复正文至少经过一次成功请求提交后才能重新回收。
    pub restored: Vec<u64>,
    pub stats: ProjectionStats,
    pub compartments: Vec<Compartment>,
    pub historian_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_page", version = 1)]
pub struct SourcePage {
    pub source: SourceRef,
    pub ordinal: usize,
    pub text: String,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub total_chars: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.source_range_page", version = 1)]
pub struct SourceRangePage {
    pub pages: Vec<SourcePage>,
    pub next_source: Option<SourceRef>,
    pub next_offset: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "agent.history_hit", version = 1)]
pub struct HistoryHit {
    pub source: SourceRef,
    pub ordinal: usize,
    pub preview: String,
}

/// 安装/恢复时登记尚未分配身份的追加消息；已有身份的原文不能被改写。
pub fn synchronize(session: &mut Session) -> RecoveryResult<()> {
    session.recovery.synchronize(session.id, &session.messages)
}

fn message_digest(message: &Message) -> u64 {
    super::digest(std::slice::from_ref(message))
}
