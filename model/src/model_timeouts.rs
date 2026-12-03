//! HTTP模型分阶段超时；null代表该阶段没有时限，不设置请求总时限
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub(crate) fn client(timeouts: &ModelTimeouts) -> Result<reqwest::Client> {
    timeouts.validate()?;
    let mut builder =
        reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(ms) = timeouts.connect_ms {
        builder = builder.connect_timeout(std::time::Duration::from_millis(ms));
    }
    builder
        .build()
        .map_err(|_| Error::Configuration("HTTP客户端".into()))
}
pub(crate) fn transport_error(
    error: &reqwest::Error,
    timeouts: &ModelTimeouts,
    phase: ModelTimeoutPhase,
) -> Error {
    if error.is_connect() {
        if error.is_timeout()
            && let Some(timeout_ms) = timeouts.connect_ms
        {
            return Error::ModelTimeout {
                phase: ModelTimeoutPhase::Connect,
                timeout_ms,
            };
        }
        return Error::ModelTransport {
            phase: ModelTimeoutPhase::Connect,
        };
    }
    Error::ModelTransport { phase }
}
/// 分阶段毫秒时限，None 显式禁用该项；没有请求总超时。
/// 平台 Instant 的可表示上限由 ModelTimeouts::validate 在运行时核对
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
pub struct ModelTimeouts {
    /// 建立连接，默认 30 秒
    #[schemars(range(min = 1))]
    pub connect_ms: Option<u64>,
    /// 等待响应头，默认 180 秒
    #[schemars(range(min = 1))]
    pub response_headers_ms: Option<u64>,
    /// 相邻响应块之间的空闲上限，默认 180 秒，每块重置
    #[schemars(range(min = 1))]
    pub read_idle_ms: Option<u64>,
}
impl Default for ModelTimeouts {
    fn default() -> Self {
        Self {
            connect_ms: Some(30_000),
            response_headers_ms: Some(180_000),
            read_idle_ms: Some(180_000),
        }
    }
}
impl ModelTimeouts {
    /// 拒绝零值及无法由 Instant 表示的正时限，返回 Configuration
    pub fn validate(&self) -> Result<()> {
        for (name, value) in [
            ("connect_ms", self.connect_ms),
            ("response_headers_ms", self.response_headers_ms),
            ("read_idle_ms", self.read_idle_ms),
        ] {
            if let Some(value) = value
                && (value == 0
                    || std::time::Instant::now()
                        .checked_add(std::time::Duration::from_millis(value))
                        .is_none())
            {
                return Err(Error::Configuration(format!(
                    "model.timeouts.{name}须为有效正整数毫秒或null"
                )));
            }
        }
        Ok(())
    }
}
/// 超时/传输错误中的明确阶段，不依据错误字符串猜测
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTimeoutPhase {
    /// 建立网络连接
    Connect,
    /// 等待响应头
    ResponseHeaders,
    /// 流式响应体读取
    ResponseBody,
}
impl ModelTimeoutPhase {
    /// 返回固定诊断标签，不输出 URL、Header 或供应商正文
    pub fn key(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::ResponseHeaders => "response_headers",
            Self::ResponseBody => "response_body",
        }
    }
}
pub(crate) async fn wait<T>(
    limit: Option<u64>,
    phase: ModelTimeoutPhase,
    future: impl std::future::Future<Output = T>,
) -> Result<T> {
    match limit {
        Some(timeout_ms) => tokio::time::timeout(
            std::time::Duration::from_millis(timeout_ms),
            future,
        )
        .await
        .map_err(|_| Error::ModelTimeout { phase, timeout_ms }),
        None => Ok(future.await),
    }
}
