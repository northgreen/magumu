//! HTTP模型分阶段超时；null代表该阶段没有时限，不设置请求总时限
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelTimeouts {
    pub connect_ms: Option<u64>,
    pub response_headers_ms: Option<u64>,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTimeoutPhase {
    Connect,
    ResponseHeaders,
    ResponseBody,
}
impl ModelTimeoutPhase {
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
        Some(timeout_ms) => {
            tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), future)
                .await
                .map_err(|_| Error::ModelTimeout { phase, timeout_ms })
        }
        None => Ok(future.await),
    }
}
