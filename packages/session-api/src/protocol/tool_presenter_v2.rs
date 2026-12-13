//! 旧版工具展示协议的固定拥有型数据与类型化转换。
use super::*;

macro_rules! frozen_error {
    (
        units [$($unit:ident),* $(,)?],
        tuples [$($tuple:ident($value:ident: $ty:ty)),* $(,)?],
        records [
            $($record:ident {
                $($field:ident: $field_ty:ty),* $(,)?
            }),* $(,)?
        ]
    ) => {
        #[derive(Clone)]
        enum Error8 {
            $($unit,)*
            $($tuple($ty),)*
            $($record {
                $($field: $field_ty,)*
            },)*
        }

        wire_enum!(error8, Error8, "agent.error", version = 8,
            units [$($unit),*],
            tuples [$($tuple($value: $ty)),*],
            records [$($record {
                $($field: $field_ty,)*
            }),*]
        );

        impl TryFrom<crate::Error> for Error8 {
            type Error = crate::Error;

            fn try_from(value: crate::Error) -> crate::Result<Self> {
                match value {
                    error @ (crate::Error::Recovery(_)
                        | crate::Error::SourceWindowRebuildRequired(_)) => {
                        Err(crate::Error::Protocol(format!(
                            "旧展示协议无法表达来源错误：{}", error.kind(),
                        )))
                    }
                    crate::Error::Collaboration(reason) => {
                        Err(crate::Error::Protocol(format!(
                            "旧展示协议无法表达群协作错误：{reason}",
                        )))
                    }
                    crate::Error::Compute(_) => Err(crate::Error::Protocol(
                        "旧展示协议无法表达原kind Compute".into(),
                    )),
                    crate::Error::WorkspaceUnavailable(_) => {
                        Err(crate::Error::Protocol(
                            "旧展示协议无法表达原kind WorkspaceUnavailable".into(),
                        ))
                    }
                    crate::Error::RequestInterrupted => {
                        Err(crate::Error::Protocol(
                            "旧展示协议无法表达原kind RequestInterrupted".into(),
                        ))
                    }
                    $(crate::Error::$unit => Ok(Self::$unit),)*
                    $(crate::Error::$tuple($value) => {
                        Ok(Self::$tuple($value))
                    },)*
                    $(crate::Error::$record { $($field,)* } => {
                        Ok(Self::$record { $($field,)* })
                    },)*
                }
            }
        }

        impl From<Error8> for crate::Error {
            fn from(value: Error8) -> Self {
                match value {
                    $(Error8::$unit => Self::$unit,)*
                    $(Error8::$tuple($value) => Self::$tuple($value),)*
                    $(Error8::$record { $($field,)* } => {
                        Self::$record { $($field,)* }
                    },)*
                }
            }
        }
    };
}

frozen_error! {
    units [
        ContextBudgetExceeded,
        Cancelled,
        Interrupted,
        NoAvailableModel,
        NetworkAuditBeforeSend,
        NetworkAuditAfterSend,
    ],
    tuples [
        Credential(reason: crate::credentials::CredentialFailure),
        Lsp(reason: crate::lsp::Failure),
        TaskCompletionUnavailable(model: String),
        TaskBudgetExceeded(dimension: TaskBudgetDimension),
        TaskCompletionRejected(reason: TaskCompletionRejection),
        Configuration(message: String),
        Unknown(message: String),
        InvalidTransition(message: String),
        PermissionDenied(message: String),
        ToolUnavailable(name: String),
        InvalidArguments(message: String),
        InvalidOutput(message: String),
        Model(message: String),
        Io(message: String),
        PartialEffects(message: String),
        Protocol(message: String),
        Knowledge(error: magumu_knowledge::Error),
        PermissionRejected(denial: crate::permission::PermissionDenied),
        Resource(error: crate::resources::ResourceError),
    ],
    records [
        Conflict {
            expected: u64,
            actual: u64,
        },
        ThinkingUnsupported {
            model: String,
            level: magumu_knowledge::Thinking,
        },
        FileAccess {
            path: String,
            reason: FileFailure,
        },
        SourceChanged {
            expected: String,
            actual: String,
        },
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
        ProviderExhausted {
            failures: Vec<crate::model_selection::failover::AttemptFailure>,
            published: bool,
        },
        ModelHttp {
            status: u16,
            code: Option<Box<str>>,
            message: String,
            retry_after_ms: Option<u64>,
        },
        CommandFailed {
            code: Option<i32>,
            stdout: String,
            stderr: String,
            truncated: bool,
        },
        Language {
            backend: String,
            message: String,
        },
    ]
}

/// 旧版工具展示协议的拥有型快照，固定使用 agent.error/v8。
#[derive(Clone)]
pub struct ToolExecution1 {
    tool_session: Option<String>,
    tool_generation: u64,
    approval: Option<ApprovalSource>,
    id: String,
    run: Id,
    agent: Id,
    name: String,
    arguments: serde_json::Value,
    state: String,
    output: Option<serde_json::Value>,
    error: Option<Error8>,
    progress: String,
    started_ms: u64,
    finished_ms: Option<u64>,
}

wire_struct!(tool_execution1, ToolExecution1, "agent.tool_execution", {
    tool_session: Option<String>,
    tool_generation: u64,
    approval: Option<ApprovalSource>,
    id: String,
    run: Id,
    agent: Id,
    name: String,
    arguments: serde_json::Value,
    state: String,
    output: Option<serde_json::Value>,
    error: Option<Error8>,
    progress: String,
    started_ms: u64,
    finished_ms: Option<u64>,
});

impl TryFrom<crate::ToolExecution> for ToolExecution1 {
    type Error = crate::Error;

    fn try_from(value: crate::ToolExecution) -> crate::Result<Self> {
        let error = value.error.map(Error8::try_from).transpose()?;
        Ok(Self {
            tool_session: value.tool_session,
            tool_generation: value.tool_generation,
            approval: value.approval,
            id: value.id,
            run: value.run,
            agent: value.agent,
            name: value.name,
            arguments: value.arguments,
            state: value.state,
            output: value.output,
            error,
            progress: value.progress,
            started_ms: value.started_ms,
            finished_ms: value.finished_ms,
        })
    }
}

impl From<ToolExecution1> for crate::ToolExecution {
    fn from(value: ToolExecution1) -> Self {
        Self {
            tool_session: value.tool_session,
            tool_generation: value.tool_generation,
            approval: value.approval,
            id: value.id,
            run: value.run,
            agent: value.agent,
            name: value.name,
            arguments: value.arguments,
            state: value.state,
            output: value.output,
            error: value.error.map(crate::Error::from),
            progress: value.progress,
            started_ms: value.started_ms,
            finished_ms: value.finished_ms,
        }
    }
}
