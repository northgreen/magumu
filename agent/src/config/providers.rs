//! Provider只选择组件协议；模型身份与预算独立于连接配置
use crate::{Error, ModelTimeouts, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub adapter: String,
    /// Adapter 工厂接口 major，不是配置文件根 version。
    #[serde(default = "default_adapter_major")]
    pub adapter_version: u32,
    pub endpoint: String,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub timeouts: ModelTimeouts,
    #[serde(default)]
    pub retry: RetryPolicy,
    #[serde(default = "concurrency")]
    pub max_concurrent: usize,
    #[serde(default = "object")]
    pub options: serde_json::Value,
    pub models: Vec<ModelConfig>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub name: String,
    pub model: String,
    pub context_length: usize,
    #[serde(default)]
    pub max_output_tokens: Option<usize>,
    #[serde(default)]
    pub output_limit: Option<usize>,
    /// 仅用于输入预算，不作为API请求的输出截断参数
    #[serde(default)]
    pub output_reserve: Option<usize>,
    #[serde(default = "object")]
    pub parameters: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub statuses: Vec<u16>,
    pub transport_errors: bool,
}
fn default_adapter_major() -> u32 {
    crate::components::adapter::ADAPTER_PROTOCOL_MAJOR
}
fn concurrency() -> usize {
    4
}
fn object() -> serde_json::Value {
    serde_json::json!({})
}
impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            initial_delay_ms: 500,
            max_delay_ms: 10000,
            statuses: vec![429, 502, 503, 504],
            transport_errors: false,
        }
    }
}
fn identity(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}
impl ModelConfig {
    pub fn output_reserve(&self) -> usize {
        self.output_reserve
            .unwrap_or(self.max_output_tokens.unwrap_or(4096))
    }
    /// 未指定请求上限时使用模型能力；能力未知则由供应商决定
    pub fn output_limit(&self) -> Option<usize> {
        self.output_limit.or(self.max_output_tokens)
    }
    pub fn validate(&self) -> Result<()> {
        if !identity(&self.name)
            || self.model.trim().is_empty()
            || self.model.len() > 256
            || self.output_limit.is_some_and(|limit| {
                limit == 0
                    || limit > self.context_length
                    || self.max_output_tokens.is_some_and(|max| limit > max)
            })
            || self.output_reserve() == 0
            || self.max_output_tokens.is_some_and(|max| {
                max == 0 || max > self.context_length || self.output_reserve() > max
            })
            || self
                .context_length
                .checked_sub(self.output_reserve())
                .is_none_or(|budget| budget <= 1024)
            || !self.parameters.is_object()
        {
            return Err(Error::Configuration(
                "无效模型身份、上下文/输出预算或参数".into(),
            ));
        }
        Ok(())
    }
}
impl ProviderConfig {
    pub fn validate(&self) -> Result<()> {
        self.timeouts.validate()?;
        if !identity(&self.name)
            || !identity(&self.adapter)
            || self.adapter_version == 0
            || crate::components::adapter::interface(&self.adapter, self.adapter_version).len()
                > 256
            || self.max_concurrent == 0
            || self.max_concurrent > 1024
            || self.models.is_empty()
            || !self.options.is_object()
            || self.endpoint.trim().is_empty()
            || self.retry.max_attempts == 0
            || self.retry.max_attempts > 10
            || self.retry.initial_delay_ms == 0
            || self.retry.initial_delay_ms > self.retry.max_delay_ms
            || self.retry.max_delay_ms > 3_600_000
            || self
                .retry
                .statuses
                .iter()
                .any(|status| !matches!(status, 408 | 429 | 500 | 502 | 503 | 504))
        {
            return Err(Error::Configuration(
                "无效Provider身份、配额或重试策略".into(),
            ));
        }
        let mut names = BTreeSet::new();
        for model in &self.models {
            model.validate()?;
            if self.model_id(model).len() > 128 {
                return Err(Error::Configuration(
                    "Provider/Model完整身份不能超过128字节".into(),
                ));
            }
            if !names.insert(&model.name) {
                return Err(Error::Configuration("Provider内模型名称重复".into()));
            }
        }
        Ok(())
    }
    pub fn model_id(&self, model: &ModelConfig) -> String {
        format!("{}/{}", self.name, model.name)
    }
}
pub fn validate(providers: &[ProviderConfig]) -> Result<()> {
    let mut names = BTreeSet::new();
    for provider in providers {
        provider.validate()?;
        if !names.insert(&provider.name) {
            return Err(Error::Configuration("Provider名称重复".into()));
        }
    }
    Ok(())
}
