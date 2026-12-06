//! 角色受限的本地多 agent 执行库；Coordinator 是业务状态的唯一写者
//!
//! 模型、工具与组件在 Tokio LocalSet 中协作，耗时等待在 Actor 外执行
//! 公开 Client 是可信用户管理入口；模型只能获得实时授权后的工具能力
//! Journal 保存原始事实，上下文摘要与回收仅改变模型投影，不删除原文
#[cfg(test)]
extern crate self as magumu_orchestration;
mod approval;
mod btw;
mod btw_snapshot;
/// 显式工具组目录、统一展开与可信候选发布。
pub mod capability;
mod checkpoint;
/// 命令提供者与UI适配共用的解析及补全语法。
pub mod command_syntax;
pub mod components;
mod compute_error;
mod compute_payload;
pub use compute_error::ComputeError;
mod config;
mod input_queue;
pub mod permission;
mod run_control;
pub mod subagent;
#[cfg(test)]
#[path = "../tests/support/managed_http.rs"]
pub(crate) mod test_model_support;
#[cfg(test)]
#[path = "../../test-support/tool_provider.rs"]
pub(crate) mod test_tool_provider;
pub use approval::{
    ApprovalPolicy, ApprovalRule, ApprovalScope, ApprovalSettings,
    ApprovalSource,
};
pub mod attachments;
mod context;
mod context_query;
mod context_tools;
pub mod module_capabilities;
pub use context_tools::ContextTool;
mod context_usage;
mod coordinator;
/// 显式模型列表发现、候选与独立缓存；不发布运行模型
pub mod discovery;
mod dispatch;
mod error_debug;
mod inspection;
pub mod instructions;
mod journal;
mod lua;
pub mod runtime_prompt;
pub use attachments::{AttachmentStore, ContentBlock, ImageRef, ToolOutput};
pub mod model_bridge;
pub use context_usage::{ContextUsage, ContextUsagePart, ContextUsageSegment};
pub(crate) use model_bridge as model;
/// 面向落盘文件的受管语言服务器与 agent 工具。
pub mod lsp;
pub mod model_selection;
mod model_timeouts;
/// 可靠、独立的网络请求生命周期审计。
pub mod network_audit;
mod prompt_cache;
mod retry_failure;
pub mod thinking;
pub use retry_failure::RetryFailure;
pub mod protocol;
pub use model_timeouts::{ModelTimeoutPhase, ModelTimeouts};
pub use protocol::tool_presenter_v2::ToolExecution1;
/// 独立Agent的角色选择与持久创建授权。
pub mod agent_creation;
mod agent_creation_engine;
/// 群成员、结构化提及、消息和稳定投递事实。
pub mod collaboration;
mod collaboration_automatic;
mod collaboration_delivery;
mod collaboration_engine;
mod collaboration_routing;
mod collaboration_runtime;
mod collaboration_tasks;
mod collaboration_tools;
mod collaboration_visibility;
pub mod json_order;
mod request_control;
mod role_updates;
mod runner;
mod scheduler;
mod task_budget;
mod task_commands;
mod task_completion;
mod task_management;
mod task_review;
mod task_tools;
pub use task_management::*;
#[cfg(test)]
mod task_completion_tests;
#[cfg(test)]
mod task_review_tests;
pub use task_budget::{
    TaskBudget, TaskBudgetDimension, TaskCompletion, TaskCompletionRejection,
    TaskUsage,
};
/// 自包含工具Schema的注册和调用边缘校验。
pub mod schema;
mod tool_failure;
mod tools;
pub(crate) use magumu_tools_provider::workspace::FileFailure;
mod types;
pub mod vcs;
mod workspace;
pub use vcs::create_worktree;

pub use composition_host::Application;
pub use config::*;
pub use context::*;
pub use coordinator::*;
pub use inspection::{
    ContextInspection, ContextInspectionRequest, InspectionMaterialization,
};
pub use journal::*;
pub use lua::*;
pub use magumu_tools_provider::{Permission, ToolSpec};
pub use model::*;
pub use prompt_cache::*;
use serde::{Deserialize, Serialize};
pub use tools::*;
pub use types::*;
pub use workspace::*;

/// agent 业务结果；组件传输失败由边缘转换为 Protocol，知识错误保留内层类型
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
/// 可持久化的明确业务错误；诊断日志仅记录 kind，不能输出可能含数据的详情
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "detail")]
pub enum Error {
    /// 应用共享计算的准入或执行失败。
    Compute(ComputeError),
    /// 凭据获取失败；固定分类隔离 argv、stdout、stderr 和密钥。
    Credential(credentials::CredentialFailure),
    /// LSP 连接、文档版本或服务器生命周期失败。
    Lsp(lsp::Failure),
    /// 当前模型或完整外部后端没有宿主任务完成能力。
    TaskCompletionUnavailable(String),
    /// 显式任务硬预算已耗尽；保留准确维度。
    TaskBudgetExceeded(TaskBudgetDimension),
    /// 当前完成协议调用被拒绝。
    TaskCompletionRejected(TaskCompletionRejection),
    /// 所选模型元数据或 Adapter 明确未声明此推理等级。
    ThinkingUnsupported {
        /// 实际模型身份。
        model: String,
        /// 被拒绝的等级，绝不自动降级。
        level: magumu_knowledge::Thinking,
    },
    /// 配置、声明或装配约束不合法
    Configuration(String),
    /// 尚无已发布模型；保留配置引导，不创建模拟成功请求。
    NoAvailableModel,
    /// required审计开始记录失败；请求尚未发送。
    NetworkAuditBeforeSend,
    /// HTTP可能已完成，required审计终态保存失败；禁止重放请求。
    NetworkAuditAfterSend,
    /// 请求的业务身份不存在
    Unknown(String),
    /// 乐观版本或预期文件内容不匹配
    Conflict {
        /// 调用者期望的值
        expected: u64,
        /// 当前权威值
        actual: u64,
    },
    /// 当前任务状态不允许该转换
    InvalidTransition(String),
    /// 实时角色、任务上限或路径权限拒绝
    PermissionDenied(String),
    /// 统一权限组件的脱敏类型化拒绝。
    PermissionRejected(permission::PermissionDenied),
    /// 工具缺失、撤销或注册代次不匹配
    ToolUnavailable(String),
    /// 输入参数未通过业务或 Schema 校验
    InvalidArguments(String),
    /// 工具输出未通过声明的 Schema
    InvalidOutput(String),
    /// 预算降级后仍不能容纳输入或摘要
    ContextBudgetExceeded,
    /// 执行取消；已发生外部副作用不由此撤销
    Cancelled,
    /// 用户插话中断当前模型请求；所属Run继续处理待发输入。
    RequestInterrupted,
    /// 群协作的成员权限、修订和投递校验失败。
    Collaboration(collaboration::Failure),
    /// 非结构化模型能力失败
    Model(String),
    /// 模型提前终止，保留部分正文但不执行工具或发布摘要
    ModelIncomplete {
        /// 归一化终止原因说明
        reason: String,
    },
    /// 真实传输失败，区别于超时和 HTTP 拒绝
    ModelTransport {
        /// 失败阶段
        phase: ModelTimeoutPhase,
    },
    /// 指定阶段超过独立时限
    ModelTimeout {
        /// 连接、响应头或响应体读取阶段
        phase: ModelTimeoutPhase,
        /// 生效的毫秒上限
        timeout_ms: u64,
    },
    /// 已耗尽的 Provider 网络尝试；仅显式故障转移策略使用此类型。
    ProviderExhausted {
        /// 按实际请求顺序保存的脱敏失败链，最多十项。
        failures: Vec<model_selection::failover::AttemptFailure>,
        /// 任意观察者 push 后置为 true，消费者拒绝也视为发布。
        published: bool,
    },
    /// 供应商 HTTP 拒绝及有界可行动详情
    ModelHttp {
        /// 原始 HTTP 状态码
        status: u16,
        /// HTTP 边缘严格解析的有界 error.code；绝不从文字推断
        #[serde(default)]
        code: Option<Box<str>>,
        /// 有界错误详情，不写诊断日志
        message: String,
        /// 有界 Retry-After 提示，仅首事件前可用于退避
        #[serde(default)]
        retry_after_ms: Option<u64>,
    },
    /// 文件访问失败，保留可操作的明确分类。
    FileAccess {
        /// 失败的访问路径。
        path: String,
        /// 路径格式、边界、缺失、权限或文件类型。
        reason: FileFailure,
    },
    /// 续页来源已变化，调用方须从第一页重新读取。
    SourceChanged {
        /// 游标绑定的来源版本。
        expected: String,
        /// 当前来源版本。
        actual: String,
    },
    /// 文件或子进程 I/O 失败
    Io(String),
    /// 写入可能已开始，调用者须检查实际状态后再决定是否重试
    PartialEffects(String),
    /// 子进程失败及有界输出
    CommandFailed {
        /// 可取得时的退出码
        code: Option<i32>,
        /// 有界标准输出
        stdout: String,
        /// 有界标准错误
        stderr: String,
        /// 输出是否达到截断上限
        truncated: bool,
    },
    /// 组件、事件或模型 wire 协议不合法
    Protocol(String),
    /// 保留知识组件的明确授权、墓碑、租约与预算错误
    Knowledge(magumu_knowledge::Error),
    /// 资源额度、低空间或观测能力拒绝，保留明确业务类型。
    Resource(resources::ResourceError),
    /// 显式语言后端的准备或执行失败
    Language {
        /// 后端身份
        backend: String,
        /// 后端提供的错误详情
        message: String,
    },
    /// Actor/进程中断，不代表外部操作可安全重放
    Interrupted,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::NoAvailableModel = self {
            return write!(
                f,
                "NoAvailableModel：请配置Provider模型或装配模型组件；可用config models导入目录"
            );
        }
        if let Self::ModelIncomplete { reason } = self {
            return write!(
                f,
                "模型回复未完整结束（{reason}）；服务端提前终止输出，已收到的正文保留"
            );
        }
        if let Self::ModelTimeout { phase, timeout_ms } = self {
            let label = match phase {
                ModelTimeoutPhase::Connect => "连接建立",
                ModelTimeoutPhase::ResponseHeaders => "等待响应头",
                ModelTimeoutPhase::ResponseBody => "流式读取空闲",
            };
            return write!(f, "模型{label}超时（{timeout_ms} ms）");
        }
        if let Self::ModelHttp {
            status, message, ..
        } = self
        {
            return write!(f, "HTTP {status}: {message}");
        }
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl Error {
    /// 诊断日志仅记录稳定类型，不序列化可能包含提示词或工具数据的错误正文
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Compute(_) => "Compute",
            Self::Credential(_) => "Credential",
            Self::Lsp(_) => "Lsp",
            Self::TaskCompletionUnavailable(_) => "TaskCompletionUnavailable",
            Self::TaskBudgetExceeded(_) => "TaskBudgetExceeded",
            Self::TaskCompletionRejected(_) => "TaskCompletionRejected",
            Self::ThinkingUnsupported { .. } => "ThinkingUnsupported",
            Self::Configuration(_) => "Configuration",
            Self::NoAvailableModel => "NoAvailableModel",
            Self::NetworkAuditBeforeSend => "NetworkAuditBeforeSend",
            Self::NetworkAuditAfterSend => "NetworkAuditAfterSend",
            Self::Unknown(_) => "Unknown",
            Self::Conflict { .. } => "Conflict",
            Self::InvalidTransition(_) => "InvalidTransition",
            Self::PermissionDenied(_) | Self::PermissionRejected(_) => {
                "PermissionDenied"
            }
            Self::ToolUnavailable(_) => "ToolUnavailable",
            Self::InvalidArguments(_) => "InvalidArguments",
            Self::InvalidOutput(_) => "InvalidOutput",
            Self::ContextBudgetExceeded => "ContextBudgetExceeded",
            Self::Cancelled => "Cancelled",
            Self::RequestInterrupted => "RequestInterrupted",
            Self::Collaboration(_) => "Collaboration",
            Self::Model(_) => "Model",
            Self::ModelIncomplete { .. } => "ModelIncomplete",
            Self::ModelTransport { .. } => "ModelTransport",
            Self::ModelTimeout { .. } => "ModelTimeout",
            Self::ProviderExhausted { .. } => "ProviderExhausted",
            Self::ModelHttp { .. } => "ModelHttp",
            Self::FileAccess { .. } => "FileAccess",
            Self::SourceChanged { .. } => "SourceChanged",
            Self::Io(_) => "Io",
            Self::PartialEffects(_) => "PartialEffects",
            Self::CommandFailed { .. } => "CommandFailed",
            Self::Protocol(_) => "Protocol",
            Self::Knowledge(_) => "Knowledge",
            Self::Resource(_) => "Resource",
            Self::Language { .. } => "Language",
            Self::Interrupted => "Interrupted",
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Configuration(e.to_string())
    }
}
pub mod credentials;
pub mod knowledge;
pub mod model_catalog;
/// 资源额度、共享监测与受管模型工具。
pub mod resources;
