//! Provider 有序重试规则的配置声明及配置期正则编译
use super::providers::RetryPolicy;
use crate::retry_failure::{retry_http_status, valid_code};
use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 首事件发布前的有序规则；条件按 AND，首条命中即决定次数和退避。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = rule_schema)]
pub struct RetryRule {
    /// 稳定规则标识，1..=64 字节，限 ASCII 字母、数字、下划线和短横线
    #[schemars(
        length(min = 1, max = 64),
        regex(pattern = r"^[A-Za-z0-9_-]+$")
    )]
    pub id: String,
    /// HTTP 状态集合；省略时此条件中立，401/403 永远禁止重试
    #[serde(default)]
    #[schemars(schema_with = "http_status_schema")]
    pub http_status: Option<Vec<u16>>,
    /// error.code 精确字符串集合；省略时此条件中立
    #[serde(default)]
    #[schemars(schema_with = "code_schema")]
    pub code: Option<Vec<String>>,
    /// 仅匹配有界、已隐藏凭据的 error.message，配置期编译
    #[serde(default)]
    #[schemars(length(min = 1, max = 1024))]
    pub message_regex: Option<String>,
    /// 含首次的总尝试数；省略继承，null 无限，正整数限制次数。
    #[serde(
        default,
        deserialize_with = "present_attempts",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "attempts_schema")]
    pub max_attempts: Option<Option<u64>>,
    /// 首次退避毫秒数；省略继承默认策略
    #[serde(default)]
    #[schemars(range(min = 1, max = 3600000))]
    pub initial_delay_ms: Option<u64>,
    /// 退避上限毫秒数；省略继承默认策略，Retry-After 同样受其约束
    #[serde(default)]
    #[schemars(range(min = 1, max = 3600000))]
    pub max_delay_ms: Option<u64>,
}

pub(super) fn attempts_schema(
    _: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["integer", "null"],
        "minimum": 1,
        "maximum": u64::MAX
    })
}

fn present_attempts<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u64>::deserialize(deserializer).map(Some)
}

fn rule_schema(schema: &mut schemars::Schema) {
    // 缺省表示继承；编辑器补全必须保留继承语义。
    schema
        .get_mut("properties")
        .and_then(|fields| fields.get_mut("max_attempts"))
        .and_then(serde_json::Value::as_object_mut)
        .expect("重试次数字段为对象Schema")
        .remove("default");
    schema.insert(
        "anyOf".into(),
        serde_json::json!([
            {
                "required": ["http_status"],
                "properties": {"http_status": {"type": "array"}}
            },
            {
                "required": ["code"],
                "properties": {"code": {"type": "array"}}
            },
            {
                "required": ["message_regex"],
                "properties": {"message_regex": {"type": "string"}}
            }
        ]),
    );
    schema.insert(
        "examples".into(),
        serde_json::json!([
            {
                "id": "overloaded",
                "http_status": [409, 503],
                "code": ["overloaded", "busy"],
                "message_regex": "(?i)try again|temporar",
                "max_attempts": 3
            }
        ]),
    );
}

fn http_status_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let statuses: Vec<u16> =
        (400..=599).filter(|v| retry_http_status(*v)).collect();
    serde_json::json!({
        "type": ["array", "null"], "minItems": 1, "maxItems": 200,
        "items": {"type": "integer", "enum": statuses}, "default": null
    })
    .try_into()
    .expect("固定HTTP状态Schema")
}
fn code_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    serde_json::json!({
        "type": ["array", "null"], "minItems": 1, "maxItems": 32,
        "items": {
            "type": "string", "minLength": 1, "maxLength": 128,
            "pattern": "^[A-Za-z0-9_.:-]+$"
        }, "default": null
    })
    .try_into()
    .expect("固定供应商代码Schema")
}

pub(crate) fn compile(pattern: &str) -> Result<regex::Regex> {
    if pattern.is_empty() || pattern.len() > 1024 {
        return Err(invalid());
    }
    regex::RegexBuilder::new(pattern)
        .size_limit(256 * 1024)
        .dfa_size_limit(256 * 1024)
        .nest_limit(32)
        .build()
        .map_err(|_| invalid())
}

fn invalid() -> Error {
    Error::Configuration("无效Provider重试规则或有界正则".into())
}

impl RetryRule {
    pub(crate) fn validate(&self, policy: &RetryPolicy) -> Result<()> {
        let id = &self.id;
        let matches_http = self.http_status.is_some();
        let matches_error = self.code.is_some() || self.message_regex.is_some();
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            || (!matches_http && !matches_error)
            || self.http_status.as_ref().is_some_and(|values| {
                values.is_empty()
                    || values.len() > 200
                    || values.iter().any(|v| !retry_http_status(*v))
            })
            || self.code.as_ref().is_some_and(|values| {
                values.is_empty()
                    || values.len() > 32
                    || values.iter().any(|v| !valid_code(v))
            })
        {
            return Err(invalid());
        }
        if let Some(pattern) = &self.message_regex {
            compile(pattern)?;
        }
        let attempts = self.max_attempts.unwrap_or(policy.max_attempts);
        let initial = self.initial_delay_ms.unwrap_or(policy.initial_delay_ms);
        let maximum = self.max_delay_ms.unwrap_or(policy.max_delay_ms);
        let valid_delay =
            initial > 0 && initial <= maximum && maximum <= 3600000;
        if attempts == Some(0) || !valid_delay {
            return Err(invalid());
        }
        Ok(())
    }
}
