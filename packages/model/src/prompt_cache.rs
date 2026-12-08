//! 供应商 Prompt Cache 的请求标记与用量；不保存回复，也不参与权限判断。
//!
//! 缓存键只来自持久会话域和模型身份，不包含正文、路径或凭据。保留策略是
//! 对供应商的请求，不保证命中，也不能关闭供应商自身的透明自动缓存。
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod responses;
pub use responses::{
    ResponsesCacheMode, ResponsesCacheOptions, ResponsesCachePolicy,
    ResponsesCacheTtl,
};

#[cfg(test)]
mod responses_tests;
#[cfg(test)]
mod tests;

/// 客户端请求的缓存保留策略；默认沿用供应商隐式缓存。
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CacheRetention {
    /// 不指定保留期，由供应商决定。
    #[default]
    Auto,
    /// 不发送缓存键、保留期或显式断点。
    None,
    /// 使用供应商默认短期缓存。
    Short,
    /// 请求旧接口24小时保留；Provider必须明确声明支持。
    Long,
}
/// 缓存键兼容策略；未知代理只有显式 enabled 才发送非通用参数。
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CacheKeyMode {
    /// 仅自动识别官方 OpenAI 主机。
    #[default]
    Auto,
    /// 供应商已确认支持 prompt_cache_key。
    Enabled,
    /// 不发送 prompt_cache_key，仍可使用独立的显式断点。
    Disabled,
}
/// Provider 已确认的缓存参数能力；模型名称不参与能力判断。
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
pub enum CacheCapability {
    /// 未声明额外参数能力。
    #[default]
    None,
    /// 支持稳定prompt_cache_key。
    Key,
    /// 支持键与旧prompt_cache_retention:24h。
    #[serde(rename = "retention_24h")]
    Retention24h,
    /// 支持键与Responses prompt_cache_options。
    Responses,
}
/// 内置 Chat Completions/Responses Adapter 的严格缓存选项。
#[derive(
    Clone, Debug, Default, Deserialize, Serialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(transform = responses_constraints)]
pub struct PromptCacheConfig {
    /// Provider明确确认的缓存参数能力，默认none。
    pub capability: CacheCapability,
    /// 显式为中转发送稳定session-id/thread-id路由头；默认关闭。
    pub routing_headers: bool,
    /// 客户端保留策略，默认auto，不指定TTL。
    pub retention: CacheRetention,
    /// 缓存键兼容策略，默认 auto。
    pub key_mode: CacheKeyMode,
    /// 旧接口24h能力声明；等效于capability:retention_24h。
    pub long_retention: bool,
    /// 是否启用 Anthropic 风格的兼容端点缓存断点；不是原生 Messages API。
    pub anthropic_control: bool,
    /// 显式请求 SSE 用量帧；None 仅在官方端点或已启用键时请求。
    #[serde(
        default,
        deserialize_with = "present_stream_usage",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    pub stream_usage: Option<bool>,
    /// 仅用户显式配置时启用原生Responses缓存；省略保留既有行为。
    #[serde(
        default,
        deserialize_with = "present_responses",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ResponsesCacheOptions")]
    pub responses: Option<ResponsesCacheOptions>,
}
fn present_stream_usage<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<bool>, D::Error> {
    bool::deserialize(deserializer).map(Some)
}
fn present_responses<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<ResponsesCacheOptions>, D::Error> {
    ResponsesCacheOptions::deserialize(deserializer).map(Some)
}
fn responses_constraints(schema: &mut schemars::Schema) {
    schema.insert(
        "allOf".into(),
        json!([
            {
                "if": {"required": ["responses"]},
                "then": {
                    "required": ["capability"],
                    "properties": {
                        "capability": {"enum": ["responses"]},
                        "anthropic_control": {"enum": [false]},
                        "retention": {"enum": ["auto", "short"]},
                        "long_retention": {"enum": [false]}
                    }
                }
            },
            {
                "if": {"required": ["retention"],
                    "properties": {"retention": {"enum": ["long"]}}},
                "then": {"anyOf": [
                    {"required": ["long_retention"], "properties": {
                        "long_retention": {"enum": [true]}}},
                    {"required": ["capability"], "properties": {
                        "capability": {"enum": ["retention_24h"]}}}
                ]}
            },
            {
                "if": {"required": ["capability"], "properties": {
                    "capability": {"enum": ["responses"]}}},
                "then": {"properties": {
                    "retention": {"enum": ["auto", "short", "none"]},
                    "long_retention": {"enum": [false]}
                }}
            }
        ]),
    );
}
/// 一次请求的绝对用量快照；input 包含已缓存 token，不改变既有预算语义。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelUsage {
    /// 供应商报告的总输入，包含缓存读取与写入。
    pub input: u64,
    /// 供应商报告的输出。
    pub output: u64,
    /// 缓存读取；None 表示供应商没有提供该指标，不等于零命中。
    pub cache_read: Option<u64>,
    /// 缓存写入；None 表示供应商没有提供该指标。
    pub cache_write: Option<u64>,
    /// 输出总量内的推理 token；绝对快照，不额外累加到 output
    #[serde(default)]
    pub reasoning: Option<u64>,
}
impl ModelUsage {
    /// 校验缓存分项不超过总输入，供外置模型事件消费方复用。
    pub fn validate(&self) -> Result<()> {
        if self.reasoning.is_some_and(|count| count > self.output) {
            return Err(Error::Protocol("推理token分项超过总输出".into()));
        }
        if self
            .cache_read
            .unwrap_or(0)
            .checked_add(self.cache_write.unwrap_or(0))
            .is_none_or(|cached| cached > self.input)
        {
            return Err(Error::Protocol("缓存token分项超过总输入".into()));
        }
        Ok(())
    }
    /// 按已报告分项计算未缓存输入；不用于缩减上下文预算。
    pub fn uncached_input(&self) -> u64 {
        self.input
            .saturating_sub(self.cache_read.unwrap_or(0))
            .saturating_sub(self.cache_write.unwrap_or(0))
    }
    /// 解析 Chat Completions 用量。优先使用标准字段，兼容 DeepSeek 和 Kimi。
    ///
    /// 缺少总量的空/null帧不生成事实；错类型、负数及超出总量的分项明确报错。
    pub(crate) fn parse(value: &Value) -> Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        if !value.is_object() {
            return Err(Error::Protocol("模型usage必须为对象".into()));
        }
        if value.get("prompt_tokens").is_none()
            && value.get("completion_tokens").is_none()
        {
            return Ok(None);
        }
        let input = counter(value.get("prompt_tokens"))?.unwrap_or(0);
        let output = counter(value.get("completion_tokens"))?.unwrap_or(0);
        let details = value.get("prompt_tokens_details");
        if details.is_some_and(|v| !v.is_null() && !v.is_object()) {
            return Err(Error::Protocol("模型token详情必须为对象".into()));
        }
        let read = details
            .and_then(|v| v.get("cached_tokens"))
            .filter(|v| !v.is_null())
            .or_else(|| {
                value
                    .get("prompt_cache_hit_tokens")
                    .filter(|v| !v.is_null())
            })
            .or_else(|| value.get("cached_tokens").filter(|v| !v.is_null()));
        let cache_read = counter(read)?;
        let cache_write =
            counter(details.and_then(|v| v.get("cache_write_tokens")))?;
        let usage = Self {
            input,
            output,
            cache_read,
            cache_write,
            reasoning: counter(
                value
                    .get("completion_tokens_details")
                    .and_then(|details| details.get("reasoning_tokens")),
            )?,
        };
        usage.validate()?;
        Ok(Some(usage))
    }
}
fn counter(value: Option<&Value>) -> Result<Option<u64>> {
    value
        .filter(|value| !value.is_null())
        .map(|value| {
            value.as_u64().ok_or_else(|| {
                Error::Protocol("模型用量必须为非负u64整数".into())
            })
        })
        .transpose()
}
/// 持久项目域、Session 与用途生成不含原文的稳定请求身份。
/// 空项目域不猜测身份，直接调用者也可不提供缓存会话。
pub fn prompt_cache_scope(
    project: &str,
    session: u64,
    purpose: &str,
) -> Option<String> {
    if project.is_empty() {
        return None;
    }
    Some(digest(&[
        "magumu-cache-v1",
        project,
        &session.to_string(),
        purpose,
    ]))
}
fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())
}
/// 从中立调用关联提取稳定会话域；run及传输重试身份不参与。
pub fn audit_cache_scope(audit: Option<&crate::AuditLink>) -> Option<String> {
    let audit = audit?;
    let project = audit.project.as_deref().filter(|id| !id.is_empty())?;
    let session = audit.session?;
    Some(digest(&[
        "magumu-cache-session-v2",
        project,
        &session.to_string(),
        &audit.agent.map(|id| id.to_string()).unwrap_or_default(),
    ]))
}
impl PromptCacheConfig {
    /// 仅解析已由 Adapter Schema 验证的选项；未知字段仍由 Serde 拒绝。
    pub fn from_options(options: &Value) -> Result<Self> {
        let config: Self = options
            .get("prompt_cache")
            .map(|value| {
                serde_json::from_value(value.clone()).map_err(|error| {
                    Error::Configuration(format!(
                        "无效Prompt Cache配置：{error}"
                    ))
                })
            })
            .unwrap_or_else(|| Ok(Self::default()))?;
        config.validate_responses(true)?;
        Ok(config)
    }
    /// 在完整请求组装后标记缓存；不改变消息顺序、工具参数或授权内容。
    pub(crate) fn apply(
        &self,
        body: &mut Value,
        endpoint: &str,
        provider: &str,
        scope: Option<&str>,
    ) -> Result<()> {
        self.apply_responses(body)?;
        let url = reqwest::Url::parse(endpoint)
            .map_err(|_| Error::Configuration("无效模型地址".into()))?;
        let official = url.host_str() == Some("api.openai.com")
            && url.scheme() == "https"
            && url.port_or_known_default() == Some(443);
        let enabled = !matches!(self.retention, CacheRetention::None);
        let key_enabled = enabled
            && match self.key_mode {
                CacheKeyMode::Auto => {
                    official || self.capability != CacheCapability::None
                }
                CacheKeyMode::Enabled => true,
                CacheKeyMode::Disabled => false,
            };
        if key_enabled && let Some(scope) = scope {
            if scope.is_empty() || scope.len() > 256 {
                return Err(Error::InvalidArguments("无效缓存会话身份".into()));
            }
            let model = body["model"].as_str().unwrap_or("");
            body["prompt_cache_key"] = json!(digest(&[provider, model, scope]));
        }
        let long = matches!(self.retention, CacheRetention::Long);
        if long && !self.anthropic_control {
            body["prompt_cache_retention"] = json!("24h");
        }
        if enabled && self.anthropic_control {
            let control = if long {
                json!({"type":"ephemeral", "ttl":"1h"})
            } else {
                json!({"type":"ephemeral"})
            };
            if let Some(tools) = body["tools"].as_array_mut()
                && let Some(tool) = tools.last_mut()
            {
                tool["cache_control"] = control.clone();
            }
            if let Some(messages) = body["messages"].as_array_mut() {
                if let Some(message) = messages.iter_mut().find(|m| {
                    matches!(m["role"].as_str(), Some("system" | "developer"))
                }) {
                    mark_text(message, &control);
                }
                if let Some(message) = messages.iter_mut().rev().find(|m| {
                    matches!(
                        m["role"].as_str(),
                        Some("user" | "assistant" | "tool")
                    ) && m["content"]
                        .as_str()
                        .is_some_and(|text| !text.is_empty())
                }) {
                    mark_text(message, &control);
                }
            }
        }
        if self
            .stream_usage
            .unwrap_or(official || key_enabled || self.anthropic_control)
        {
            body["stream_options"] = json!({"include_usage":true});
        }
        tracing::debug!(
            event = "model_prompt_cache",
            enabled,
            key_sent = body.get("prompt_cache_key").is_some(),
            long_retention = long,
            long_supported = self.long_retention
                || self.capability == CacheCapability::Retention24h,
            explicit_breakpoints = enabled && self.anthropic_control,
            "缓存参数已组装；不记录缓存键或请求正文"
        );
        Ok(())
    }
}
fn mark_text(message: &mut Value, control: &Value) {
    if let Some(text) =
        message["content"].as_str().filter(|text| !text.is_empty())
    {
        message["content"] = json!([{
            "type":"text", "text":text, "cache_control":control
        }]);
    }
}
