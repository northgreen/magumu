//! 旧超时wire投影；解析、默认值、Schema及约束由模型领域持有。
use crate::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ModelTimeouts",
    into = "magumu_model::ModelTimeouts"
)]
pub struct ModelTimeouts {
    pub connect_ms: Option<u64>,
    pub response_headers_ms: Option<u64>,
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
