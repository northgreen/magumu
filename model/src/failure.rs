//! 模型领域失败保留HTTP状态、超时阶段与发送前后审计屏障。
use crate::{ModelTimeoutPhase, credentials::CredentialFailure};
use magumu_agent::execution::{CallFailure, FailureKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail")]
pub enum Failure {
    Credential(CredentialFailure),
    Configuration(String),
    NoAvailableModel,
    NetworkAuditBeforeSend,
    NetworkAuditAfterSend,
    InvalidArguments(String),
    Cancelled,
    Model(String),
    ModelIncomplete {
        reason: String,
    },
    ModelTransport {
        phase: ModelTimeoutPhase,
    },
    HttpBodyLimit {
        limit: u64,
    },
    ModelTimeout {
        phase: ModelTimeoutPhase,
        timeout_ms: u64,
    },
    ModelHttp {
        status: u16,
        code: Option<Box<str>>,
        message: String,
        retry_after_ms: Option<u64>,
    },
    ProviderExhausted {
        failures: Vec<crate::failover::AttemptFailure>,
        published: bool,
    },
    ThinkingUnsupported {
        model: String,
        level: crate::settings::ThinkingMetadata,
    },
    Io(String),
    Protocol(String),
}
impl Failure {
    /// 日志只使用固定分类，避免反射正文或凭据。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Credential(_) => "Credential",
            Self::Configuration(_) => "Configuration",
            Self::NoAvailableModel => "NoAvailableModel",
            Self::NetworkAuditBeforeSend => "NetworkAuditBeforeSend",
            Self::NetworkAuditAfterSend => "NetworkAuditAfterSend",
            Self::InvalidArguments(_) => "InvalidArguments",
            Self::Cancelled => "Cancelled",
            Self::Model(_) => "Model",
            Self::ModelIncomplete { .. } => "ModelIncomplete",
            Self::ModelTransport { .. } => "ModelTransport",
            Self::HttpBodyLimit { .. } => "HttpBodyLimit",
            Self::ModelTimeout { .. } => "ModelTimeout",
            Self::ModelHttp { .. } => "ModelHttp",
            Self::ProviderExhausted { .. } => "ProviderExhausted",
            Self::ThinkingUnsupported { .. } => "ThinkingUnsupported",
            Self::Io(_) => "Io",
            Self::Protocol(_) => "Protocol",
        }
    }
    /// 外围第三方桥可返回本领域信封；其他领域失败保持原类型并停止重试。
    pub fn from_call_failure(failure: &CallFailure) -> Option<Self> {
        if failure.domain != "model" {
            return None;
        }
        let payload = failure.payload.as_ref().clone();
        let decoded: Self =
            serde_json::from_value(payload.into_json().ok()?).ok()?;
        (decoded.kind() == failure.code).then_some(decoded)
    }
    /// 显式领域投影；payload保留完整有界分类以供外围恢复旧错误。
    pub fn into_call_failure(self) -> CallFailure {
        let kind = match &self {
            Self::Cancelled => FailureKind::Cancelled,
            Self::Protocol(_) => FailureKind::Protocol,
            Self::ModelHttp { status, .. } => FailureKind::Http {
                status: u64::from(*status),
            },
            Self::ModelTimeout { phase, .. } => FailureKind::Timeout {
                phase: phase.key().into(),
            },
            Self::Io(_) | Self::NetworkAuditAfterSend => FailureKind::Storage,
            _ => FailureKind::Provider,
        };
        let code = self.kind().to_owned();
        let payload = serde_json::to_value(&self)
            .map_err(|_| ())
            .and_then(|value| {
                composition_compat::Data::from_json(value).map_err(|_| ())
            })
            .expect("模型领域失败的固定JSON形状");
        CallFailure {
            invocation: None,
            kind,
            domain: "model".into(),
            message: code.clone().into(),
            code,
            payload: payload.into(),
        }
    }
}
impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind())
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind())
    }
}
impl std::error::Error for Failure {}
impl From<std::io::Error> for Failure {
    fn from(_: std::io::Error) -> Self {
        Self::Io("模型领域I/O失败".into())
    }
}
impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Self::Protocol("模型JSON结构无效".into())
    }
}
