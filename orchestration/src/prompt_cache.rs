//! 旧用量wire与缓存门面；配置、请求标记和用量解析归模型领域。
use crate::Result;
use serde::{Deserialize, Serialize};

pub use magumu_model::prompt_cache::{
    CacheKeyMode, CacheRetention, PromptCacheConfig, ResponsesCacheMode,
    ResponsesCacheOptions, ResponsesCachePolicy, ResponsesCacheTtl,
};

/// 单次模型请求的绝对 token 用量快照；重复绝对帧应替换，避免重复累计。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "agent.model_usage", version = 2)]
#[serde(deny_unknown_fields)]
pub struct ModelUsage {
    /// 总输入 token，包含缓存读取与缓存写入分项。
    pub input: u64,
    /// 总输出 token，包含已报告的推理 token。
    pub output: u64,
    /// 缓存读取 token；None 表示供应商未报告，零值表示已报告零读取。
    pub cache_read: Option<u64>,
    /// 缓存写入 token；None 表示供应商未报告该指标。
    pub cache_write: Option<u64>,
    /// 输出中的推理 token 分项；None 表示未知，此值已计入 output。
    #[serde(default)]
    pub reasoning: Option<u64>,
}
impl ModelUsage {
    /// 校验缓存分项之和未溢出且至多为总输入，推理分项至多为总输出；违规返回 Protocol。
    pub fn validate(&self) -> Result<()> {
        magumu_model::ModelUsage::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
    /// 从总输入扣除已报告缓存分项，采用饱和减法；仅供用量展示，上下文预算仍使用总输入。
    pub fn uncached_input(&self) -> u64 {
        magumu_model::ModelUsage::from(self.clone()).uncached_input()
    }
}
impl From<ModelUsage> for magumu_model::ModelUsage {
    fn from(value: ModelUsage) -> Self {
        Self {
            input: value.input,
            output: value.output,
            cache_read: value.cache_read,
            cache_write: value.cache_write,
            reasoning: value.reasoning,
        }
    }
}

/// 从持久项目域、会话 ID 和用途生成稳定摘要身份；空项目域返回 None。
/// 结果用于供应商缓存请求的会话隔离，保留正文、路径与凭据的私密边界。
pub fn prompt_cache_scope(
    project: &str,
    session: u64,
    purpose: &str,
) -> Option<String> {
    magumu_model::prompt_cache::prompt_cache_scope(project, session, purpose)
}
