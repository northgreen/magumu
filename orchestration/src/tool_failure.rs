use crate::Error;
use magumu_tools_provider::Error as ToolFailure;

impl From<ToolFailure> for Error {
    fn from(error: ToolFailure) -> Self {
        match error {
            ToolFailure::Configuration(value) => Self::Configuration(value),
            ToolFailure::Protocol(value) => Self::Protocol(value),
            ToolFailure::Io(value) => Self::Io(value),
            ToolFailure::InvalidArguments(value) => {
                Self::InvalidArguments(value)
            }
            ToolFailure::InvalidOutput(value) => Self::InvalidOutput(value),
            ToolFailure::ToolUnavailable(value) => Self::ToolUnavailable(value),
            ToolFailure::PermissionDenied(value) => {
                Self::PermissionDenied(value)
            }
            ToolFailure::Cancelled => Self::Cancelled,
            ToolFailure::PartialEffects(value) => Self::PartialEffects(value),
            ToolFailure::FileAccess { path, reason } => {
                Self::FileAccess { path, reason }
            }
            ToolFailure::Conflict { expected, actual } => {
                Self::Conflict { expected, actual }
            }
            ToolFailure::SourceChanged { expected, actual } => {
                Self::SourceChanged { expected, actual }
            }
            ToolFailure::CommandFailed {
                code,
                stdout,
                stderr,
                truncated,
            } => Self::CommandFailed {
                code,
                stdout,
                stderr,
                truncated,
            },
            ToolFailure::Lsp(failure) => Self::Lsp(failure),
            ToolFailure::Language { backend, message } => {
                Self::Language { backend, message }
            }
        }
    }
}
