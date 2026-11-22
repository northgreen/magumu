//! Role-scoped, local multi-agent execution and observable dispatch.
mod approval;
mod checkpoint;
pub mod components;
mod config;
pub use approval::{ApprovalPolicy, ApprovalRule, ApprovalScope, ApprovalSettings, ApprovalSource};
mod context;
mod coordinator;
mod dispatch;
pub mod instructions;
mod journal;
mod lua;
mod model;
mod model_diagnostics;
mod model_timeouts;
pub mod protocol;
pub use model_timeouts::{ModelTimeoutPhase, ModelTimeouts};
mod runner;
mod scheduler;
mod schema;
mod tools;
mod types;
mod workspace;

pub use composition_host::Application;
pub use config::*;
pub use context::*;
pub use coordinator::*;
pub use journal::*;
pub use lua::*;
pub use model::*;
use serde::{Deserialize, Serialize};
pub use tools::*;
pub use types::*;
pub use workspace::*;

pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "detail")]
pub enum Error {
    Configuration(String),
    Unknown(String),
    Conflict {
        expected: u64,
        actual: u64,
    },
    InvalidTransition(String),
    PermissionDenied(String),
    ToolUnavailable(String),
    InvalidArguments(String),
    InvalidOutput(String),
    ContextBudgetExceeded,
    Cancelled,
    Model(String),
    ModelIncomplete {
        reason: String,
    },
    ModelTransport {
        phase: ModelTimeoutPhase,
    },
    ModelTimeout {
        phase: ModelTimeoutPhase,
        timeout_ms: u64,
    },
    ModelHttp {
        status: u16,
        message: String,
        #[serde(default)]
        retry_after_ms: Option<u64>,
    },
    Io(String),
    PartialEffects(String),
    CommandFailed {
        code: Option<i32>,
        stdout: String,
        stderr: String,
        truncated: bool,
    },
    Protocol(String),
    Knowledge(next_knowledge::Error),
    Language {
        backend: String,
        message: String,
    },
    Interrupted,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
            Self::Configuration(_) => "Configuration",
            Self::Unknown(_) => "Unknown",
            Self::Conflict { .. } => "Conflict",
            Self::InvalidTransition(_) => "InvalidTransition",
            Self::PermissionDenied(_) => "PermissionDenied",
            Self::ToolUnavailable(_) => "ToolUnavailable",
            Self::InvalidArguments(_) => "InvalidArguments",
            Self::InvalidOutput(_) => "InvalidOutput",
            Self::ContextBudgetExceeded => "ContextBudgetExceeded",
            Self::Cancelled => "Cancelled",
            Self::Model(_) => "Model",
            Self::ModelIncomplete { .. } => "ModelIncomplete",
            Self::ModelTransport { .. } => "ModelTransport",
            Self::ModelTimeout { .. } => "ModelTimeout",
            Self::ModelHttp { .. } => "ModelHttp",
            Self::Io(_) => "Io",
            Self::PartialEffects(_) => "PartialEffects",
            Self::CommandFailed { .. } => "CommandFailed",
            Self::Protocol(_) => "Protocol",
            Self::Knowledge(_) => "Knowledge",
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
pub mod knowledge;
