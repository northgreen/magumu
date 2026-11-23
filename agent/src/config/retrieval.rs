//! 检索能力显式启用；连接和凭据始终引用已有Provider。
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetrievalConfig {
    pub conditions: Vec<ConditionBinding>,
    pub embedding: Option<SemanticModel>,
    pub rerank: Option<SemanticModel>,
    pub git: Option<GitConfig>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionBinding {
    pub checker: String,
    pub interface: String,
    pub tools: Vec<String>,
    pub http_origins: Vec<String>,
    pub timeout_ms: u64,
    pub interval_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticModel {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    /// 开放组件接口；内置HTTP服务为knowledge.semantic/v1。
    pub interface: String,
    pub dimensions: u32,
    pub generation: u64,
    pub timeout_ms: u64,
    pub max_input_bytes: u32,
    pub window_ms: u64,
    pub window_tokens: u64,
    pub window_money_micros: u64,
    pub price_per_million_micros: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitConfig {
    pub limit: u32,
    pub before_unix_seconds: u64,
    pub timeout_ms: u64,
}
/// 价格属于单个模型，窗口与硬上限属于项目共享账本。
#[derive(PartialEq, Eq)]
struct ProjectBudget {
    window_ms: u64,
    tokens: u64,
    money_micros: Option<u64>,
}
impl From<&SemanticModel> for ProjectBudget {
    fn from(model: &SemanticModel) -> Self {
        Self {
            window_ms: model.window_ms,
            tokens: model.window_tokens,
            money_micros: Some(model.window_money_micros),
        }
    }
}
impl From<&next_knowledge::MaintenanceConfig> for ProjectBudget {
    fn from(config: &next_knowledge::MaintenanceConfig) -> Self {
        Self {
            window_ms: config.window_ms,
            tokens: config.window_tokens,
            money_micros: config.window_money_micros,
        }
    }
}
impl RetrievalConfig {
    /// 同一SQLite账本只接受一个项目窗口；未启用维护时不施加其默认限额。
    pub fn validate_project_budget(
        &self,
        maintenance: &next_knowledge::MaintenanceConfig,
    ) -> Result<()> {
        if !maintenance.enabled {
            return Ok(());
        }
        for model in [&self.embedding, &self.rerank].into_iter().flatten() {
            if ProjectBudget::from(model) != ProjectBudget::from(maintenance) {
                return Err(Error::Configuration(
                    "retrieval与knowledge必须共用项目费用窗口和硬限额".into(),
                ));
            }
        }
        Ok(())
    }
    pub fn validate(&self, providers: &[super::ProviderConfig]) -> Result<()> {
        if self.conditions.len() > 64 {
            return Err(Error::Configuration("最多64个条件检查器".into()));
        }
        let mut names = std::collections::BTreeSet::new();
        for binding in &self.conditions {
            if binding.checker.is_empty()
                || binding.checker.len() > 128
                || !names.insert(&binding.checker)
                || binding.interface.is_empty()
                || binding.interface.len() > 256
                || binding.tools.len() > 3
                || binding.http_origins.len() > 32
                || !(1..=60_000).contains(&binding.timeout_ms)
                || !(1..=31_622_400_000).contains(&binding.interval_ms)
                || binding
                    .tools
                    .iter()
                    .any(|tool| !["fs.metadata", "git.read", "http.head"].contains(&tool.as_str()))
                || binding.http_origins.iter().any(|origin| {
                    reqwest::Url::parse(origin).map_or(true, |url| {
                        !matches!(url.scheme(), "http" | "https")
                            || !url.username().is_empty()
                            || url.password().is_some()
                            || url.origin().ascii_serialization() != *origin
                    })
                })
            {
                return Err(Error::Configuration(
                    "retrieval.conditions授权/时间边界无效".into(),
                ));
            }
        }
        for model in [&self.embedding, &self.rerank].into_iter().flatten() {
            let endpoint = reqwest::Url::parse(&model.endpoint)
                .map_err(|_| Error::Configuration("retrieval.endpoint无效".into()))?;
            let provider = providers
                .iter()
                .find(|provider| provider.name == model.provider)
                .ok_or_else(|| Error::Configuration("retrieval.provider不存在".into()))?;
            let origin = reqwest::Url::parse(&provider.endpoint)
                .map_err(|_| Error::Configuration("Provider.endpoint无效".into()))?
                .origin();
            if endpoint.origin() != origin
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.fragment().is_some()
            {
                return Err(Error::Configuration(
                    "retrieval.endpoint必须属于所选Provider的同一origin".into(),
                ));
            }
            if model.interface == "knowledge.semantic/v1"
                && !matches!(endpoint.scheme(), "http" | "https")
            {
                return Err(Error::Configuration("内置语义Provider只接受HTTP(S)".into()));
            }
            if !providers
                .iter()
                .any(|provider| provider.name == model.provider)
                || model.model.is_empty()
                || model.model.len() > 256
                || model.endpoint.len() > 4096
                || model.interface.is_empty()
                || model.interface.len() > 256
                || !(1..=65536).contains(&model.dimensions)
                || model.generation == 0
                || model.generation > i64::MAX as u64
                || !(1..=3_600_000).contains(&model.timeout_ms)
                || !(1..=262144).contains(&model.max_input_bytes)
                || !(1..=31_622_400_000).contains(&model.window_ms)
                || model.window_tokens == 0
                || model.window_tokens < u64::from(model.max_input_bytes)
                || model.window_tokens > i64::MAX as u64
                || model.window_money_micros > i64::MAX as u64
                || model.price_per_million_micros > i64::MAX as u64
            {
                return Err(Error::Configuration(
                    "retrieval模型/Provider/限额无效".into(),
                ));
            }
        }
        if let (Some(embed), Some(rank)) = (&self.embedding, &self.rerank)
            && ProjectBudget::from(embed) != ProjectBudget::from(rank)
        {
            return Err(Error::Configuration(
                "embedding/rerank必须共用项目费用窗口和硬限额".into(),
            ));
        }
        if let Some(git) = &self.git
            && (!(1..=1000).contains(&git.limit)
                || !(1..=60_000).contains(&git.timeout_ms)
                || git.before_unix_seconds > i64::MAX as u64)
        {
            return Err(Error::Configuration(
                "retrieval.git限量/截止/超时无效".into(),
            ));
        }
        Ok(())
    }
}
