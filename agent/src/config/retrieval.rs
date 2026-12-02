//! 检索能力显式启用；连接和凭据始终引用已有Provider。
use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const CONDITION_TOOLS: &[&str] = &["fs.metadata", "git.read", "http.head"];
const MAX_ORIGINS: usize = 32;
const MAX_CHECKER_BYTES: usize = 128;
const MAX_INTERFACE_BYTES: usize = 256;
const MAX_MODEL_BYTES: usize = 256;
const MAX_ENDPOINT_BYTES: usize = 4096;
const MAX_CONDITIONS: usize = 64;
const MAX_CHECK_MS: u64 = 60_000;
const YEAR_MS: u64 = 31_622_400_000;
const MAX_MODEL_MS: u64 = 3_600_000;
const MAX_DIMENSIONS: u32 = 65536;
const MAX_INPUT_BYTES: u32 = 262144;
const MAX_COMMITS: u32 = 1000;
const SQLITE_MAX: u64 = i64::MAX as u64;

/// 显式检索能力清单，默认不启用远端模型或 Git 档案摄取。
/// Provider 引用、同源端点、唯一检查器和共享费用窗口由
/// RetrievalConfig::validate/validate_project_budget 校验
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RetrievalConfig {
    /// 外部条件检查器的精确能力绑定
    #[schemars(length(max = MAX_CONDITIONS))]
    pub conditions: Vec<ConditionBinding>,
    /// 可选语义向量模型
    pub embedding: Option<SemanticModel>,
    /// 可选候选重排模型
    pub rerank: Option<SemanticModel>,
    /// 可选有界 Git 档案摄取
    pub git: Option<GitConfig>,
}
/// 检查器只能读取这些显式外部信号，不读取对话推测未来
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConditionBinding {
    /// 条件中的 checker 名称，最多 128 UTF-8 字节；字节预算由 validate 核对
    #[schemars(length(min = 1, max = MAX_CHECKER_BYTES))]
    pub checker: String,
    /// 提供检查能力的组件接口，最多 256 UTF-8 字节，由 validate 核对
    #[schemars(length(min = 1, max = MAX_INTERFACE_BYTES))]
    pub interface: String,
    /// 精确工具白名单，仅支持受限 metadata/git/head 能力
    #[schemars(schema_with = "condition_tools")]
    pub tools: Vec<String>,
    /// HTTP HEAD 可访问的精确 HTTP(S) origin，不接受凭据或路径；
    /// URL 规范化比较由 RetrievalConfig::validate 核对
    #[schemars(length(max = MAX_ORIGINS))]
    pub http_origins: Vec<String>,
    /// 单次观察的毫秒时限
    #[schemars(range(min = 1, max = MAX_CHECK_MS))]
    pub timeout_ms: u64,
    /// 未满足条件的下次检查间隔
    #[schemars(range(min = 1, max = YEAR_MS))]
    pub interval_ms: u64,
}
/// 语义模型绑定及持久费用准入，不隐式借用聊天协议
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticModel {
    /// 复用连接、凭据和并发的 Provider 名称
    pub provider: String,
    /// 语义能力端点，最多 4096 UTF-8 字节；URL 和字节预算由 validate 核对
    #[schemars(length(min = 1, max = MAX_ENDPOINT_BYTES))]
    pub endpoint: String,
    /// 语义模型身份，最多 256 UTF-8 字节，由 validate 核对
    #[schemars(length(min = 1, max = MAX_MODEL_BYTES))]
    pub model: String,
    /// 开放组件接口；内置HTTP服务为knowledge.semantic/v1。
    /// 最多 256 UTF-8 字节，字节预算由 validate 核对
    #[schemars(length(min = 1, max = MAX_INTERFACE_BYTES))]
    pub interface: String,
    /// 向量维度，参与派生索引身份
    #[schemars(range(min = 1, max = MAX_DIMENSIONS))]
    pub dimensions: u32,
    /// 绑定代次，变更时隔离旧索引
    #[schemars(range(min = 1, max = SQLITE_MAX))]
    pub generation: u64,
    /// 真实请求毫秒时限
    #[schemars(range(min = 1, max = MAX_MODEL_MS))]
    pub timeout_ms: u64,
    /// 单次 UTF-8 输入字节上限
    #[schemars(range(min = 1, max = MAX_INPUT_BYTES))]
    pub max_input_bytes: u32,
    /// 项目共享费用窗口毫秒数
    #[schemars(range(min = 1, max = YEAR_MS))]
    pub window_ms: u64,
    /// 项目窗口 token 硬上限，不能小于 max_input_bytes；
    /// 跨字段关系由 RetrievalConfig::validate 核对
    #[schemars(range(min = 1, max = SQLITE_MAX))]
    pub window_tokens: u64,
    /// 项目窗口微货币硬上限
    #[schemars(range(max = SQLITE_MAX))]
    pub window_money_micros: u64,
    /// 每百万 token 的微货币保守报价
    #[schemars(range(max = SQLITE_MAX))]
    pub price_per_million_micros: u64,
}
/// 显式 Git 档案读取界限；提交记录是派生档案，不是项目事实
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitConfig {
    /// 最多摄取的提交数量
    #[schemars(range(min = 1, max = MAX_COMMITS))]
    pub limit: u32,
    /// 只读取此 Unix 秒时间之前的提交
    #[schemars(range(max = SQLITE_MAX))]
    pub before_unix_seconds: u64,
    /// 子进程毫秒时限
    #[schemars(range(min = 1, max = MAX_CHECK_MS))]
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
impl From<&magumu_knowledge::MaintenanceConfig> for ProjectBudget {
    fn from(config: &magumu_knowledge::MaintenanceConfig) -> Self {
        Self {
            window_ms: config.window_ms,
            tokens: config.window_tokens,
            money_micros: config.window_money_micros,
        }
    }
}
fn condition_tools(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array",
        "maxItems": CONDITION_TOOLS.len(),
        "items": { "type": "string", "enum": CONDITION_TOOLS }
    })
}

impl RetrievalConfig {
    /// 同一SQLite账本只接受一个项目窗口；未启用维护时不施加其默认限额。
    pub fn validate_project_budget(
        &self,
        maintenance: &magumu_knowledge::MaintenanceConfig,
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
        if self.conditions.len() > MAX_CONDITIONS {
            return Err(Error::Configuration("最多64个条件检查器".into()));
        }
        let mut names = std::collections::BTreeSet::new();
        for binding in &self.conditions {
            if binding.checker.is_empty()
                || binding.checker.len() > MAX_CHECKER_BYTES
                || !names.insert(&binding.checker)
                || binding.interface.is_empty()
                || binding.interface.len() > MAX_INTERFACE_BYTES
                || binding.tools.len() > CONDITION_TOOLS.len()
                || binding.http_origins.len() > MAX_ORIGINS
                || !(1..=MAX_CHECK_MS).contains(&binding.timeout_ms)
                || !(1..=YEAR_MS).contains(&binding.interval_ms)
                || binding
                    .tools
                    .iter()
                    .any(|tool| !CONDITION_TOOLS.contains(&tool.as_str()))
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
            let endpoint =
                reqwest::Url::parse(&model.endpoint).map_err(|_| {
                    Error::Configuration("retrieval.endpoint无效".into())
                })?;
            let provider = providers
                .iter()
                .find(|provider| provider.name == model.provider)
                .ok_or_else(|| {
                    Error::Configuration("retrieval.provider不存在".into())
                })?;
            let origin = reqwest::Url::parse(&provider.endpoint)
                .map_err(|_| {
                    Error::Configuration("Provider.endpoint无效".into())
                })?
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
                return Err(Error::Configuration(
                    "内置语义Provider只接受HTTP(S)".into(),
                ));
            }
            if !providers
                .iter()
                .any(|provider| provider.name == model.provider)
                || model.model.is_empty()
                || model.model.len() > MAX_MODEL_BYTES
                || model.endpoint.len() > MAX_ENDPOINT_BYTES
                || model.interface.is_empty()
                || model.interface.len() > MAX_INTERFACE_BYTES
                || !(1..=MAX_DIMENSIONS).contains(&model.dimensions)
                || model.generation == 0
                || model.generation > SQLITE_MAX
                || !(1..=MAX_MODEL_MS).contains(&model.timeout_ms)
                || !(1..=MAX_INPUT_BYTES).contains(&model.max_input_bytes)
                || !(1..=YEAR_MS).contains(&model.window_ms)
                || model.window_tokens == 0
                || model.window_tokens < u64::from(model.max_input_bytes)
                || model.window_tokens > SQLITE_MAX
                || model.window_money_micros > SQLITE_MAX
                || model.price_per_million_micros > SQLITE_MAX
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
            && (!(1..=MAX_COMMITS).contains(&git.limit)
                || !(1..=MAX_CHECK_MS).contains(&git.timeout_ms)
                || git.before_unix_seconds > SQLITE_MAX)
        {
            return Err(Error::Configuration(
                "retrieval.git限量/截止/超时无效".into(),
            ));
        }
        Ok(())
    }
}
