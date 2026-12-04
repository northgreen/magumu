//! 旧超时wire投影；解析、默认值、Schema及约束由模型领域持有。
use crate::Result;
use serde::{Deserialize, Serialize};

/// 模型 HTTP 请求的独立阶段时限；单位为毫秒，null 显式关闭相应时限。
/// 配置省略时使用模型领域默认值，各阶段独立计时，整体请求保持无总时限。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ModelTimeouts",
    into = "magumu_model::ModelTimeouts"
)]
pub struct ModelTimeouts {
    /// 建立网络连接的正整数毫秒时限；默认 30_000，None 关闭。
    pub connect_ms: Option<u64>,
    /// 等待响应头的正整数毫秒时限；默认 180_000，None 关闭。
    pub response_headers_ms: Option<u64>,
    /// 相邻响应体块间的正整数空闲毫秒上限；每块重置，默认 180_000，None 关闭。
    pub read_idle_ms: Option<u64>,
}
impl Default for ModelTimeouts {
    fn default() -> Self {
        magumu_model::ModelTimeouts::default().into()
    }
}
impl schemars::JsonSchema for ModelTimeouts {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <magumu_model::ModelTimeouts as schemars::JsonSchema>::schema_name()
    }
    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <magumu_model::ModelTimeouts as schemars::JsonSchema>::json_schema(
            generator,
        )
    }
}
impl ModelTimeouts {
    /// 委托模型领域拒绝零值及平台 Instant 无法表示的时限，返回 Configuration。
    pub fn validate(&self) -> Result<()> {
        magumu_model::ModelTimeouts::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
}
impl From<ModelTimeouts> for magumu_model::ModelTimeouts {
    fn from(value: ModelTimeouts) -> Self {
        Self {
            connect_ms: value.connect_ms,
            response_headers_ms: value.response_headers_ms,
            read_idle_ms: value.read_idle_ms,
        }
    }
}
impl From<magumu_model::ModelTimeouts> for ModelTimeouts {
    fn from(value: magumu_model::ModelTimeouts) -> Self {
        Self {
            connect_ms: value.connect_ms,
            response_headers_ms: value.response_headers_ms,
            read_idle_ms: value.read_idle_ms,
        }
    }
}

/// 模型超时或传输错误的明确阶段，供结构化诊断使用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTimeoutPhase {
    /// 网络连接建立阶段。
    Connect,
    /// 等待 HTTP 响应头阶段。
    ResponseHeaders,
    /// 流式响应体读取阶段。
    ResponseBody,
}
impl ModelTimeoutPhase {
    /// 返回固定诊断键：connect、response_headers 或 response_body。
    pub fn key(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::ResponseHeaders => "response_headers",
            Self::ResponseBody => "response_body",
        }
    }
}
