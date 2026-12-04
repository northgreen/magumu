//! 模型领域失败保留HTTP状态、超时阶段与发送前后审计屏障。
use crate::{ModelTimeoutPhase, credentials::CredentialFailure};
use magumu_agent::execution::{CallFailure, FailureKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail")]
/// 模型领域的固定失败分类；`Debug`、`Display` 和受管错误消息仅输出分类名。
/// 结构化载荷保留阶段、状态与策略匹配详情，日志应使用 `kind()`。
pub enum Failure {
    /// 凭据获取、格式校验或有界登记失败，保留固定子分类。
    Credential(CredentialFailure),
    /// Provider、模型或策略配置未通过静态校验。
    Configuration(String),
    /// 请求的模型未在当前工厂中发布。
    NoAvailableModel,
    /// 必需审计的开始记录失败；业务发送尚未执行。
    NetworkAuditBeforeSend,
    /// 发送路径中的审计内容或结束记录失败；外部请求可能已经生效。
    NetworkAuditAfterSend,
    /// 中立请求参数或 HTTP 能力边界校验失败。
    InvalidArguments(String),
    /// 调用取消信号已触发。
    Cancelled,
    /// 模型生成或供应商协议处理失败的领域说明。
    Model(String),
    /// 生成因长度限制、内容过滤或供应商异常结束而未完整完成。
    ModelIncomplete {
        /// 协议边缘提供的未完成原因。
        reason: String,
    },
    /// 模型网络传输失败，保留实际发生阶段。
    ModelTransport {
        /// 连接、响应头或响应正文阶段。
        phase: ModelTimeoutPhase,
    },
    /// HTTP 响应正文累计字节数超过调用方设定的上限。
    HttpBodyLimit {
        /// 允许读取的最大正文长度，单位为字节。
        limit: u64,
    },
    /// 模型网络阶段超过配置时限。
    ModelTimeout {
        /// 超时发生的连接、响应头或正文阶段。
        phase: ModelTimeoutPhase,
        /// 该阶段的配置时限，单位为毫秒。
        timeout_ms: u64,
    },
    /// 供应商以 HTTP 错误状态拒绝请求。
    ModelHttp {
        /// 真实 HTTP 响应状态码。
        status: u16,
        /// 通过边缘校验的供应商错误码；缺失或无效时为 `None`。
        code: Option<Box<str>>,
        /// 供重试规则匹配的错误说明；内置 HTTP 边缘负责限长与脱敏。
        message: String,
        /// 服务端建议的等待毫秒数；缺失或无法解析时为 `None`。
        retry_after_ms: Option<u64>,
    },
    /// Provider 尝试结束时的失败汇总，供外围故障转移裁决使用。
    ProviderExhausted {
        /// 有界分类采样，保留首末及阻断转移的见证；不代表总尝试次数。
        failures: Vec<crate::failover::AttemptFailure>,
        /// 是否已尝试向消费者发布事件；为真时禁止重放请求。
        published: bool,
    },
    /// 请求的显式推理等级超出模型或 Adapter 声明的能力。
    ThinkingUnsupported {
        /// 被拒绝的模型身份。
        model: String,
        /// 请求使用的有限推理等级。
        level: crate::settings::ThinkingMetadata,
    },
    /// 模型领域本地 I/O 失败的固定说明。
    Io(String),
    /// 中立合同、JSON 结构或响应投影违反协议。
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
