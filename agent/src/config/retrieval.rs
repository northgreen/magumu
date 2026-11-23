//! 检索能力显式启用；连接和凭据始终引用已有Provider。
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// 显式检索能力清单，默认不启用远端模型或 Git 档案摄取
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetrievalConfig {
    /// 外部条件检查器的精确能力绑定
    pub conditions: Vec<ConditionBinding>,
    /// 可选语义向量模型
    pub embedding: Option<SemanticModel>,
    /// 可选候选重排模型
    pub rerank: Option<SemanticModel>,
    /// 可选有界 Git 档案摄取
    pub git: Option<GitConfig>,
}
/// 检查器只能读取这些显式外部信号，不读取对话推测未来
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionBinding {
    /// 条件中的 checker 名称
    pub checker: String,
    /// 提供检查能力的组件接口
    pub interface: String,
    /// 精确工具白名单，仅支持受限 metadata/git/head 能力
    pub tools: Vec<String>,
    /// HTTP HEAD 可访问的精确 origin
    pub http_origins: Vec<String>,
    /// 单次观察的毫秒时限
    pub timeout_ms: u64,
    /// 未满足条件的下次检查间隔
    pub interval_ms: u64,
}
/// 语义模型绑定及持久费用准入，不隐式借用聊天协议
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticModel {
    /// 复用连接、凭据和并发的 Provider 名称
    pub provider: String,
    /// 语义能力端点
    pub endpoint: String,
    /// 语义模型身份
    pub model: String,
    /// 开放组件接口；内置HTTP服务为knowledge.semantic/v1。
    pub interface: String,
    /// 向量维度，参与派生索引身份
    pub dimensions: u32,
    /// 绑定代次，变更时隔离旧索引
    pub generation: u64,
    /// 真实请求毫秒时限
    pub timeout_ms: u64,
    /// 单次 UTF-8 输入字节上限
    pub max_input_bytes: u32,
    /// 项目共享费用窗口毫秒数
    pub window_ms: u64,
    /// 项目窗口 token 硬上限
    pub window_tokens: u64,
    /// 项目窗口微货币硬上限
    pub window_money_micros: u64,
    /// 每百万 token 的微货币保守报价
    pub price_per_million_micros: u64,
}
/// 显式 Git 档案读取界限；提交记录是派生档案，不是项目事实
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitConfig {
    /// 最多摄取的提交数量
    pub limit: u32,
    /// 只读取此 Unix 秒时间之前的提交
    pub before_unix_seconds: u64,
    /// 子进程毫秒时限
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
    /// 核对 providers 引用、能力白名单、绑定身份与额度，失败为 Configuration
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
