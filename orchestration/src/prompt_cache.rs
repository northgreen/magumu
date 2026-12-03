//! 旧用量wire与缓存门面；配置、请求标记和用量解析归模型领域。
use crate::Result;
use serde::{Deserialize, Serialize};

pub use magumu_model::prompt_cache::{
    CacheKeyMode, CacheRetention, PromptCacheConfig, ResponsesCacheMode,
    ResponsesCacheOptions, ResponsesCachePolicy, ResponsesCacheTtl,
};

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
    pub input: u64,
    pub output: u64,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    #[serde(default)]
    pub reasoning: Option<u64>,
}
impl ModelUsage {
    pub fn validate(&self) -> Result<()> {
        magumu_model::ModelUsage::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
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

pub fn prompt_cache_scope(
    project: &str,
    session: u64,
    purpose: &str,
) -> Option<String> {
    magumu_model::prompt_cache::prompt_cache_scope(project, session, purpose)
}
