//! Provider只选择组件协议；模型身份与预算独立于连接配置
use crate::{Error, ModelTimeouts, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
/// 严格 Provider 连接策略；聊天和语义能力复用同一并发槽
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// 唯一 Provider 名称
    pub name: String,
    /// Adapter API type 名称
    pub adapter: String,
    /// Adapter 工厂接口 major，不是配置文件根 version。
    #[serde(default = "default_adapter_major")]
    pub adapter_version: u32,
    /// Adapter 解释的连接地址
    pub endpoint: String,
    /// 凭据环境变量名，不保存明文密钥
    pub api_key_env: Option<String>,
    /// 分阶段超时
    #[serde(default)]
    pub timeouts: ModelTimeouts,
    /// 首事件发布前可用的重试策略
    #[serde(default)]
    pub retry: RetryPolicy,
    /// 跨模型/能力共享的实际请求并发上限
    #[serde(default = "concurrency")]
    pub max_concurrent: usize,
    /// 由 Adapter 描述 Schema 严格校验的选项
    #[serde(default = "object")]
    pub options: serde_json::Value,
    /// 各模型身份和预算
    pub models: Vec<ModelConfig>,
}
/// 模型能力声明与请求上限，独立于 Provider 的连接策略
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    /// Provider 内的模型名，用于构成 Provider/Model 别名
    pub name: String,
    /// 供应商模型身份
    pub model: String,
    /// 总上下文 token 容量
    pub context_length: usize,
    /// 模型声明的最大输出能力
    #[serde(default)]
    pub max_output_tokens: Option<usize>,
    /// 显式请求输出上限；None 使用已声明能力
    #[serde(default)]
    pub output_limit: Option<usize>,
    /// 仅用于输入预算，不作为API请求的输出截断参数
    #[serde(default)]
    pub output_reserve: Option<usize>,
    /// Adapter Schema 校验的模型参数
    #[serde(default = "object")]
    pub parameters: serde_json::Value,
}
/// 有界重试策略；发布任何模型事件后不得重放请求
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetryPolicy {
    /// 总尝试数，含首次，范围 1..=10
    pub max_attempts: u32,
    /// 首次退避毫秒数
    pub initial_delay_ms: u64,
    /// 退避毫秒上限，不持有并发许可
    pub max_delay_ms: u64,
    /// 允许重试的结构化 HTTP 状态码
    pub statuses: Vec<u16>,
    /// 是否允许首事件前的传输错误重试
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
    /// 输入预算预留：显式值优先，再用模型最大输出，最后默认 4096
    pub fn output_reserve(&self) -> usize {
        self.output_reserve
            .unwrap_or(self.max_output_tokens.unwrap_or(4096))
    }
    /// 未指定请求上限时使用模型能力；能力未知则由供应商决定
    pub fn output_limit(&self) -> Option<usize> {
        self.output_limit.or(self.max_output_tokens)
    }
    /// 校验身份、输出/输入预算和参数对象，失败为 Configuration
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
    /// 校验连接、超时、重试、并发和模型唯一性，不发网络请求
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
    /// 返回稳定的 Provider名/Model名 组合别名，不使用供应商 model 字段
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
