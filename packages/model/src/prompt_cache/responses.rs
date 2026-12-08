use super::{CacheCapability, CacheRetention, PromptCacheConfig};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Responses原生缓存的断点选择方式。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Deserialize,
    Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesCacheMode {
    /// 服务端自动选择断点。
    #[default]
    Implicit,
    /// 使用客户端显式选择的稳定前缀断点。
    Explicit,
}

/// 新Responses接口的缓存期限，与旧接口24h分别声明。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Deserialize,
    Serialize,
    schemars::JsonSchema,
)]
pub enum ResponsesCacheTtl {
    /// 30分钟。
    #[default]
    #[serde(rename = "30m")]
    ThirtyMinutes,
    /// 12小时。
    #[serde(rename = "12h")]
    TwelveHours,
}

/// 客户端断点策略。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Deserialize,
    Serialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ResponsesCachePolicy {
    /// 保持请求内容，由供应商选择缓存前缀。
    #[default]
    None,
    /// 在开头连续system/developer文本前缀末尾添加断点。
    StablePrefix,
}

/// Provider声明responses能力后才允许发送的新协议参数。
#[derive(
    Clone, Debug, Default, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(transform = policy_constraints)]
pub struct ResponsesCacheOptions {
    /// implicit由服务端选择，explicit使用稳定前缀断点。
    pub mode: ResponsesCacheMode,
    /// 省略时使用供应商默认TTL，显式null无效。
    #[serde(
        default,
        deserialize_with = "present_ttl",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ResponsesCacheTtl")]
    pub ttl: Option<ResponsesCacheTtl>,
    /// 客户端断点策略，始终留在本地。
    pub policy: ResponsesCachePolicy,
}

fn present_ttl<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<ResponsesCacheTtl>, D::Error> {
    ResponsesCacheTtl::deserialize(deserializer).map(Some)
}

fn policy_constraints(schema: &mut schemars::Schema) {
    schema.insert(
        "anyOf".into(),
        json!([
            {"properties": {"mode": {"enum": ["implicit"]},
                "policy": {"enum": ["none"]}}},
            {"required": ["mode", "policy"], "properties": {
                "mode": {"enum": ["explicit"]},
                "policy": {"enum": ["stable_prefix"]}
            }}
        ]),
    );
}

impl PromptCacheConfig {
    /// 离线校验Provider能力与缓存请求组合，失败返回Configuration。
    pub fn validate_responses(&self, responses_api: bool) -> Result<()> {
        if matches!(self.retention, CacheRetention::Long)
            && !(self.long_retention
                || self.capability == CacheCapability::Retention24h)
        {
            return Err(Error::Configuration(
                "retention:long要求Provider声明retention_24h能力".into(),
            ));
        }
        if self.capability == CacheCapability::Responses
            && (!responses_api
                || self.long_retention
                || matches!(self.retention, CacheRetention::Long))
        {
            return Err(Error::Configuration(
                "responses缓存能力仅支持Responses API的新TTL参数".into(),
            ));
        }
        let Some(options) = &self.responses else {
            return Ok(());
        };
        if !responses_api
            || self.capability != CacheCapability::Responses
            || self.long_retention
            || self.anthropic_control
            || !matches!(
                self.retention,
                CacheRetention::Auto | CacheRetention::Short
            )
        {
            return Err(Error::Configuration(
                "prompt_cache.responses要求Responses API及responses能力".into(),
            ));
        }
        let explicit = options.mode == ResponsesCacheMode::Explicit;
        if explicit != (options.policy == ResponsesCachePolicy::StablePrefix) {
            return Err(Error::Configuration(
                "Responses explicit要求stable_prefix；implicit要求none".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn apply_responses(&self, body: &mut Value) -> Result<()> {
        self.validate_responses(
            body.get("input").is_some_and(Value::is_array),
        )?;
        let Some(options) = &self.responses else {
            return Ok(());
        };
        if options.mode == ResponsesCacheMode::Explicit {
            let (message, block) = stable_prefix_breakpoint(&body["input"])?;
            body["input"][message]["content"][block]["prompt_cache_breakpoint"] =
                json!({"mode":"explicit"});
        }
        let mut wire = json!({"mode": options.mode});
        if let Some(ttl) = options.ttl {
            wire["ttl"] = json!(ttl);
        }
        body["prompt_cache_options"] = wire;
        Ok(())
    }
}

fn stable_prefix_breakpoint(input: &Value) -> Result<(usize, usize)> {
    let mut last_text = None;
    for (message_index, message) in
        input.as_array().into_iter().flatten().enumerate()
    {
        if !matches!(message["role"].as_str(), Some("system" | "developer"))
            || message.get("type").is_some_and(|kind| kind != "message")
        {
            break;
        }
        let Some(content) = message["content"].as_array() else {
            break;
        };
        for (block_index, block) in content.iter().enumerate() {
            if block["type"] == "input_text"
                && block["text"].as_str().is_some_and(|text| !text.is_empty())
            {
                last_text = Some((message_index, block_index));
            }
        }
    }
    last_text.ok_or_else(|| {
        Error::Configuration(
            "Responses explicit缓存缺少开头连续system/developer文本前缀".into(),
        )
    })
}
