//! 上下文算法失败；对外会话错误仅在调用层转换。

/// 预算、来源与摘要准备失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// 外层受管能力的原始失败，保留明确类型和完整有界载荷。
    Host(Box<magumu_session_api::Error>),
    /// 输入超过硬预算或输出预留无可用余额。
    ContextBudgetExceeded,
    /// 冻结摘要超过单组、输入或累计摘要的定量上限。
    SummaryLimit {
        /// 超额的处理阶段。
        stage: crate::SummaryLimitStage,
        /// 工具组或摘要区间的绝对起点。
        ordinal: usize,
        /// 已观察到的大小，单位取决于阶段。
        actual: usize,
        /// 此阶段允许的最大大小。
        limit: usize,
    },
    /// 请求已取消.
    Cancelled,
    /// 摘要模型执行失败。
    Model(String),
    /// 摘要以异常终态结束。
    ModelIncomplete {
        /// 终态分类和解释。
        reason: String,
    },
    /// 来源或投影协议失配。
    Protocol(String),
    /// 调用输入非法。
    InvalidArguments(String),
    /// 冻结副本无法完成稳定投影。
    InvalidTransition(String),
    /// 来源身份、墓碑或恢复保护校验失败。
    Recovery(crate::RecoveryError),
    /// 本地指纹或派生正文编码失败。
    Encoding(String),
}

/// 上下文领域结果。
pub type Result<T> = std::result::Result<T, Failure>;

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        Self::Encoding(error.to_string())
    }
}

impl From<crate::RecoveryError> for Failure {
    fn from(error: crate::RecoveryError) -> Self {
        Self::Recovery(error)
    }
}

impl From<Failure> for magumu_session_api::Error {
    fn from(error: Failure) -> Self {
        match error {
            Failure::Host(error) => *error,
            Failure::ContextBudgetExceeded => Self::ContextBudgetExceeded,
            Failure::SummaryLimit { .. } => Self::Protocol(error.to_string()),
            Failure::Cancelled => Self::Cancelled,
            Failure::Model(message) => Self::Model(message),
            Failure::ModelIncomplete { reason } => {
                Self::ModelIncomplete { reason }
            }
            Failure::Protocol(message) => Self::Protocol(message),
            Failure::InvalidArguments(message) => {
                Self::InvalidArguments(message)
            }
            Failure::InvalidTransition(message) => {
                Self::InvalidTransition(message)
            }
            Failure::Recovery(error) => Self::Recovery(error),
            Failure::Encoding(message) => Self::Protocol(message),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Host(error) => std::fmt::Display::fmt(error, formatter),
            Self::ContextBudgetExceeded => {
                formatter.write_str("上下文输入超过预算")
            }
            Self::SummaryLimit {
                stage,
                ordinal,
                actual,
                limit,
            } => {
                write!(
                    formatter,
                    "冻结摘要 {stage:?} 超额（ordinal={ordinal}，{actual} > {limit}）"
                )
            }
            Self::Cancelled => formatter.write_str("上下文准备已取消"),
            Self::Model(message)
            | Self::Protocol(message)
            | Self::InvalidArguments(message)
            | Self::InvalidTransition(message)
            | Self::Encoding(message) => formatter.write_str(message),
            Self::ModelIncomplete { reason } => formatter.write_str(reason),
            Self::Recovery(error) => write!(formatter, "{error:?}"),
        }
    }
}
impl std::error::Error for Failure {}

#[cfg(test)]
mod properties {
    use super::*;
    use magumu_session_api::{Error, ModelTimeoutPhase};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn host_failure_preserves_kind_and_payload(
            variant in 0u8..6,
            phase in 0u8..3,
            timeout_ms in any::<u64>(),
            status in 400u16..600,
            code in proptest::option::of("[a-z_]{0,32}"),
            message in ".{0,128}",
            retry_after_ms in proptest::option::of(any::<u64>()),
        ) {
            let phase = match phase {
                0 => ModelTimeoutPhase::Connect,
                1 => ModelTimeoutPhase::ResponseHeaders,
                _ => ModelTimeoutPhase::ResponseBody,
            };
            let original = match variant {
                0 => Error::ModelTimeout { phase, timeout_ms },
                1 => Error::ModelTransport { phase },
                2 => Error::ModelHttp {
                    status,
                    code: code.map(String::into_boxed_str),
                    message,
                    retry_after_ms,
                },
                3 => Error::Cancelled,
                4 => Error::ModelIncomplete { reason: message },
                _ => Error::Protocol(message),
            };
            let wire = serde_json::to_value(&original).unwrap();
            let restored = Error::from(Failure::Host(
                Box::new(original.clone()),
            ));
            let restored_wire = serde_json::to_value(&restored).unwrap();
            prop_assert_eq!(&restored_wire["kind"], &wire["kind"]);
            prop_assert_eq!(restored_wire, wire);
            prop_assert_eq!(restored, original);
        }
    }
}
