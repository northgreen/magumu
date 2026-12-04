use super::{CacheRetention, PromptCacheConfig};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
/// Responses 原生缓存的断点选择方式。
#[serde(rename_all = "snake_case")]
pub enum ResponsesCacheMode {
    /// 服务端自动选择断点。
    #[default]
    Implicit,
    /// 只使用客户端提供的稳定前缀断点。
    Explicit,
}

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
/// 供应商缓存的最短保留期限。
pub enum ResponsesCacheTtl {
    /// 30 分钟。
    #[default]
    #[serde(rename = "30m")]
    ThirtyMinutes,
    /// 12 小时。
    #[serde(rename = "12h")]
    TwelveHours,
}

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
/// 客户端断点选择策略。
#[serde(rename_all = "snake_case")]
pub enum ResponsesCachePolicy {
    /// 不添加客户端断点。
    #[default]
    None,
    /// 在稳定前缀末尾添加断点。
    StablePrefix,
}

/// 原生 Responses 缓存仅由用户显式开启；代理与模型支持由用户确认。
/// 2026官方guide列出30m/12h，缓存写费分别为1.25x/2.5x：
/// <https://developers.openai.com/api/docs/guides/prompt-caching>
#[derive(
    Clone, Debug, Default, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(transform = policy_constraints)]
pub struct ResponsesCacheOptions {
    /// implicit由服务端选择断点；explicit只使用客户端稳定前缀断点。
    pub mode: ResponsesCacheMode,
    /// 最短缓存期限；30m与12h由供应商按各模型缓存写入价格计费。
    pub ttl: ResponsesCacheTtl,
    /// 客户端断点选择策略，始终留在本地。
    pub policy: ResponsesCachePolicy,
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
    /// 校验显式 Responses 缓存选项；选项缺失时直接成功。
    /// 启用时要求 `responses_api` 为真、short 保留策略及关闭 Anthropic 控制，
    /// 并校验 implicit/none 或 explicit/stable_prefix 配对；违反约束返回配置失败。
    pub fn validate_responses(&self, responses_api: bool) -> Result<()> {
        let Some(options) = &self.responses else {
            return Ok(());
        };
        if !responses_api {
            return Err(Error::Configuration(
                "prompt_cache.responses仅支持Responses API".into(),
            ));
        }
        if !matches!(self.retention, CacheRetention::Short)
            || self.anthropic_control
        {
            return Err(Error::Configuration(
                concat!(
                    "prompt_cache.responses要求retention:short且",
                    "anthropic_control:false"
                )
                .into(),
            ));
        }
        let explicit = options.mode == ResponsesCacheMode::Explicit;
        if explicit != (options.policy == ResponsesCachePolicy::StablePrefix) {
            return Err(Error::Configuration(
                concat!(
                    "Responses explicit缓存要求policy:stable_prefix；",
                    "implicit要求policy:none"
                )
                .into(),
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
            let part = &mut body["input"][message]["content"][block];
            part["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
        }
        body["prompt_cache_options"] =
            json!({"mode":options.mode,"ttl":options.ttl});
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
            "Responses explicit缓存缺少开头连续system/developer input_text稳定前缀".into(),
        )
    })
}
