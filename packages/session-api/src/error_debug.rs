//! 业务错误的诊断格式；HTTP 消息和供应商代码仅保留在显式业务载荷
use crate::Error;
use std::fmt;
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkspaceUnavailable(diagnostic) => {
                f.debug_tuple(self.kind()).field(diagnostic).finish()
            }
            Self::Recovery(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::SourceWindowRebuildRequired(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::Collaboration(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::Compute(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::Credential(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::Lsp(reason) => f.debug_tuple("Lsp").field(reason).finish(),
            Self::TaskCompletionUnavailable(model) => {
                f.debug_tuple(self.kind()).field(model).finish()
            }
            Self::TaskBudgetExceeded(dimension) => {
                f.debug_tuple(self.kind()).field(dimension).finish()
            }
            Self::TaskCompletionRejected(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::ThinkingUnsupported { model, level } => f
                .debug_struct(self.kind())
                .field("model", model)
                .field("level", level)
                .finish(),
            Self::ProviderExhausted {
                failures,
                published,
            } => f
                .debug_struct(self.kind())
                .field("failures", failures)
                .field("published", published)
                .finish(),
            Self::ModelHttp {
                status,
                retry_after_ms,
                ..
            } => f
                .debug_struct("ModelHttp")
                .field("status", status)
                .field("retry_after_ms", retry_after_ms)
                .finish_non_exhaustive(),
            Self::Configuration(v)
            | Self::Unknown(v)
            | Self::InvalidTransition(v)
            | Self::PermissionDenied(v)
            | Self::ToolUnavailable(v)
            | Self::InvalidArguments(v)
            | Self::InvalidOutput(v)
            | Self::Model(v)
            | Self::Io(v)
            | Self::PartialEffects(v)
            | Self::Protocol(v) => f.debug_tuple(self.kind()).field(v).finish(),
            Self::NoAvailableModel
            | Self::NetworkAuditBeforeSend
            | Self::NetworkAuditAfterSend
            | Self::ContextBudgetExceeded
            | Self::Cancelled
            | Self::RequestInterrupted
            | Self::Interrupted => f.write_str(self.kind()),
            Self::Conflict { expected, actual } => f
                .debug_struct(self.kind())
                .field("expected", expected)
                .field("actual", actual)
                .finish(),
            Self::FileAccess { path, reason } => f
                .debug_struct(self.kind())
                .field("path", path)
                .field("reason", reason)
                .finish(),
            Self::SourceChanged { expected, actual } => f
                .debug_struct(self.kind())
                .field("expected", expected)
                .field("actual", actual)
                .finish(),
            Self::ModelIncomplete { reason } => {
                f.debug_struct(self.kind()).field("reason", reason).finish()
            }
            Self::ModelTransport { phase } => {
                f.debug_struct(self.kind()).field("phase", phase).finish()
            }
            Self::ModelTimeout { phase, timeout_ms } => f
                .debug_struct(self.kind())
                .field("phase", phase)
                .field("timeout_ms", timeout_ms)
                .finish(),
            Self::CommandFailed {
                code,
                stdout,
                stderr,
                truncated,
            } => f
                .debug_struct(self.kind())
                .field("code", code)
                .field("stdout", stdout)
                .field("stderr", stderr)
                .field("truncated", truncated)
                .finish(),
            Self::Knowledge(v) => f.debug_tuple(self.kind()).field(v).finish(),
            Self::Resource(v) => f.debug_tuple(self.kind()).field(v).finish(),
            Self::PermissionRejected(reason) => {
                f.debug_tuple(self.kind()).field(reason).finish()
            }
            Self::Language { backend, message } => f
                .debug_struct(self.kind())
                .field("backend", backend)
                .field("message", message)
                .finish(),
        }
    }
}
