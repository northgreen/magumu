//! Provider只选择组件协议；模型身份与预算独立于连接配置
use crate::{Error, ModelTimeouts, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
/// 严格 Provider 连接策略；聊天和语义能力复用同一并发槽
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, remote = "Self")]
#[schemars(transform = provider_models_schema)]
pub struct ProviderSettings {
    /// 唯一Provider名称；组合身份生成的core接口最多256字节，
    /// 组合约束及唯一性由ProviderSettings::validate核对
    #[schemars(schema_with = "identity_schema")]
    pub name: String,
    /// Adapter API type 名称
    #[schemars(schema_with = "identity_schema")]
    pub adapter: String,
    /// 内部已解析的Adapter major；磁盘配置由宿主按服务引用解析。
    #[serde(skip)]
    #[schemars(skip)]
    pub adapter_version: u32,
    /// Adapter 解释的连接地址，不得全为空白，由 ProviderSettings::validate 核对
    #[schemars(length(min = 1))]
    pub endpoint: String,
    /// 凭据环境变量名；首次真实请求读取，成功值仅在当前进程复用。
    /// 与 api_key 互斥；查询、计数及装配保持纯检查。
    #[serde(default)]
    #[schemars(schema_with = "credential_environment_schema")]
    pub api_key_env: Option<String>,
    /// 明文直接值或 {"argv":["program","arg"],"timeout_ms":10000}。
    /// 命令 stdout 最多 16KiB，去掉末尾 CR/LF 后校验 Bearer 值。
    #[serde(default)]
    #[schemars(schema_with = "crate::credentials::source_schema")]
    pub api_key: Option<crate::credentials::CredentialSource>,
    /// 分阶段超时
    #[serde(default)]
    pub timeouts: ModelTimeouts,
    /// 首事件发布前可用的重试策略
    #[serde(default)]
    pub retry: RetryPolicy,
    /// 跨模型/能力共享的实际请求并发上限
    #[serde(default = "concurrency")]
    #[schemars(range(min = 1, max = MAX_CONCURRENT))]
    pub max_concurrent: usize,
    /// 开放纯数据选项，由 Adapter 描述中的 options Schema 严格校验
    #[serde(default = "object")]
    #[schemars(with = "std::collections::BTreeMap<String, serde_json::Value>")]
    pub options: serde_json::Value,
    /// 显式模型列表发现设置；省略时不启用，不从生成地址推断路径
    #[serde(default)]
    pub discovery: Option<crate::discovery::DiscoverySettings>,
    /// 各模型身份和预算；启用 discovery 时可留空，仅保存待配置候选
    #[serde(default)]
    #[schemars(with = "Vec<crate::model_catalog::RawModelDeclaration>")]
    pub models: Vec<ModelSettings>,
}
/// 已解析的模型身份与预算；原始磁盘声明由RawModelDeclaration承载。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelSettings {
    /// 显式替换模型专属层；相对声明配置文件解析。
    /// 省略或 null 自动按真实远端 ID 选择，不改变公共运行规范。
    #[serde(default)]
    #[schemars(length(min = 1))]
    pub prompt_file: Option<std::path::PathBuf>,
    /// 模型工具能力；显式 false 拒绝携带工具的请求。
    #[serde(default)]
    pub tools: Option<bool>,
    /// 模型元数据确认的推理等级；空或未知时拒绝显式 thinking。
    #[serde(default)]
    pub thinking_levels: Option<Vec<crate::settings::ThinkingMetadata>>,
    /// 模型已确认的输入模态；未知或省略只允许text，图片须显式包含image
    #[serde(default)]
    pub input_modalities: Option<Vec<String>>,
    /// Provider 内的模型名，用于构成 Provider/Model 别名
    #[schemars(schema_with = "crate::model_catalog::name_schema")]
    pub name: String,
    /// 供应商模型身份，最多 256 UTF-8 字节且不全为空白；
    /// 字节上限由 ModelSettings::validate 核对
    #[schemars(schema_with = "crate::model_catalog::remote_schema")]
    pub model: String,
    /// 总上下文 token 容量
    #[schemars(range(min = MIN_CONTEXT_LENGTH))]
    pub context_length: usize,
    /// 模型声明的最大输出能力
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub max_output_tokens: Option<usize>,
    /// 显式请求输出上限；省略或 null 使用 max_output_tokens，
    /// 能力也未声明时由供应商决定；不能超过上下文或已声明输出能力
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub output_limit: Option<usize>,
    /// 仅用于输入预算，不作为API请求的输出截断参数；省略或 null
    /// 使用 max_output_tokens，否则默认 4096。上下文减预留须大于 1024，
    /// 且预留不能超过已声明输出能力；由 ModelSettings::validate 核对
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub output_reserve: Option<usize>,
    /// 开放纯数据参数，由 Adapter 描述中的 parameters Schema 校验
    #[serde(default = "object")]
    #[schemars(with = "std::collections::BTreeMap<String, serde_json::Value>")]
    pub parameters: serde_json::Value,
}
impl serde::Serialize for ProviderSettings {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for ProviderSettings {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = super::document::deserialize(deserializer)?;
        if value.get("adapter_version").is_some() {
            return Err(D::Error::custom("请删除Provider字段 adapter_version"));
        }
        let mut document = serde_json::json!({"providers": [value]});
        crate::model_catalog::resolve_document(&mut document)
            .map_err(D::Error::custom)?;
        Self::deserialize(document["providers"][0].take())
            .map_err(D::Error::custom)
    }
}
/// 首事件前的重试策略；发布任何模型事件后停止重放请求
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RetryPolicy {
    /// 所有实际尝试均为阶段超时后使用的有序目标；目标为 Provider
    /// 或 provider/model。每个逻辑请求最多转移八次，首事件后禁止转移。
    #[schemars(schema_with = "failover_schema")]
    pub failover: Vec<String>,
    /// 含首次的总尝试数；省略为 1，null 无限，正整数限制次数。
    #[schemars(schema_with = "super::retry::attempts_schema")]
    pub max_attempts: Option<u64>,
    /// 首次退避毫秒数；不能超过 max_delay_ms，由 ProviderSettings::validate 核对
    #[schemars(range(min = 1, max = MAX_RETRY_DELAY_MS))]
    pub initial_delay_ms: u64,
    /// 退避毫秒上限，不持有并发许可
    #[schemars(range(min = 1, max = MAX_RETRY_DELAY_MS))]
    pub max_delay_ms: u64,
    /// 允许重试的结构化 HTTP 状态码
    #[schemars(transform = retry_statuses)]
    pub statuses: Vec<u16>,
    /// 是否允许首事件前的传输错误重试
    pub transport_errors: bool,
    /// 有序首条命中规则；未命中沿用默认策略，最多 32 条
    #[schemars(length(max = 32))]
    pub rules: Vec<super::retry::RetryRule>,
}
const RETRY_STATUSES: &[u16] = &[408, 429, 500, 502, 503, 504];
const MAX_CONCURRENT: usize = 1024;
const MAX_RETRY_DELAY_MS: u64 = 3_600_000;
const INPUT_MARGIN: usize = 1024;
const MIN_CONTEXT_LENGTH: usize = INPUT_MARGIN + 2;

fn failover_schema(
    generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    let provider = crate::model_catalog::provider_schema(generator);
    let model = crate::model_catalog::reference_schema(generator);
    schemars::json_schema!({
        "type": "array",
        "maxItems": 8,
        "uniqueItems": true,
        "items": {"anyOf": [provider, model]}
    })
}

fn identity_schema(
    generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    crate::model_catalog::provider_schema(generator)
}
fn credential_environment_schema(
    _: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["string", "null"],
        "minLength": 1,
        "pattern": r"^[^\s=\u0000]+$"
    })
}
fn retry_statuses(schema: &mut schemars::Schema) {
    schema.insert(
        "items".into(),
        serde_json::json!({
            "type": "integer",
            "enum": RETRY_STATUSES
        }),
    );
}

/// 只有显式启用发现才允许尚未配置正式模型；Schema 与运行时保持一致。
fn provider_models_schema(schema: &mut schemars::Schema) {
    schema.insert(
        "not".into(),
        serde_json::json!({
            "required": ["api_key", "api_key_env"],
            "properties": {
                "api_key": {"not": {"type": "null"}},
                "api_key_env": {"not": {"type": "null"}}
            }
        }),
    );
    schema.insert(
        "anyOf".into(),
        serde_json::json!([
            {
                "required": ["discovery"],
                "properties": {"discovery": {"type": "object"}}
            },
            {
                "required": ["models"],
                "properties": {"models": {"minItems": 1}}
            }
        ]),
    );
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
            failover: vec![],
            max_attempts: Some(1),
            initial_delay_ms: 500,
            max_delay_ms: 10000,
            statuses: vec![429, 502, 503, 504],
            transport_errors: false,
            rules: vec![],
        }
    }
}
fn identity(name: &str) -> bool {
    crate::model_catalog::valid_provider_id(name)
}
impl ModelSettings {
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
        if self
            .prompt_file
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(Error::Configuration(
                "prompt_file 须为非空文件路径".into(),
            ));
        }
        if !crate::model_catalog::valid_model_name(&self.name) {
            return Err(Error::Configuration("name无效".into()));
        }
        if !crate::model_catalog::valid_remote_id(&self.model) {
            return Err(Error::Configuration("model无效".into()));
        }
        if self.output_limit.is_some_and(|limit| {
            limit == 0
                || limit > self.context_length
                || self.max_output_tokens.is_some_and(|max| limit > max)
        }) || self.output_reserve() == 0
            || self.max_output_tokens.is_some_and(|max| {
                max == 0
                    || max > self.context_length
                    || self.output_reserve() > max
            })
            || self
                .context_length
                .checked_sub(self.output_reserve())
                .is_none_or(|budget| budget <= INPUT_MARGIN)
            || !self.parameters.is_object()
        {
            return Err(Error::Configuration(
                "无效模型身份、上下文/输出预算或参数".into(),
            ));
        }
        Ok(())
    }
}
impl ProviderSettings {
    /// 校验连接、超时、重试、并发和模型唯一性，不发网络请求
    pub fn validate(&self) -> Result<()> {
        self.timeouts.validate()?;
        crate::credentials::validate(
            self.api_key_env.as_deref(),
            self.api_key.as_ref(),
        )?;
        if let Some(settings) = &self.discovery {
            settings.validate()?;
        }
        if !identity(&self.name)
            || !identity(&self.adapter)
            || self.adapter.len().saturating_mul(2)
                + 14
                + self.adapter_version.to_string().len()
                > 256
            || self.max_concurrent == 0
            || self.max_concurrent > MAX_CONCURRENT
            || (self.models.is_empty() && self.discovery.is_none())
            || !self.options.is_object()
            || self.endpoint.trim().is_empty()
            || self.api_key_env.as_ref().is_some_and(|name| {
                name.is_empty()
                    || name.contains(['=', '\0'])
                    || name.chars().any(char::is_whitespace)
            })
            || self.retry.max_attempts == Some(0)
            || self.retry.initial_delay_ms == 0
            || self.retry.initial_delay_ms > self.retry.max_delay_ms
            || self.retry.max_delay_ms > MAX_RETRY_DELAY_MS
            || self
                .retry
                .statuses
                .iter()
                .any(|status| !RETRY_STATUSES.contains(status))
        {
            return Err(Error::Configuration(
                "无效Provider身份、配额或重试策略".into(),
            ));
        }
        if self.retry.rules.len() > 32 {
            return Err(Error::Configuration("重试规则最多32条".into()));
        }
        let mut ids = BTreeSet::new();
        for rule in &self.retry.rules {
            rule.validate(&self.retry)?;
            if !ids.insert(&rule.id) {
                return Err(Error::Configuration("重试规则id重复".into()));
            }
        }
        let mut names = std::collections::BTreeMap::new();
        for (index, model) in self.models.iter().enumerate() {
            model.validate()?;
            if self.model_id(model).len() > 256 {
                return Err(Error::Configuration(
                    "Provider/Model完整身份不能超过256字节".into(),
                ));
            }
            if self.model_id(model).len().saturating_mul(2) + 15 > 256 {
                return Err(Error::Configuration(format!(
                    "Provider {} /models/{index}/name: 生成接口超过256字节，请设置更短name别名",
                    self.name,
                )));
            }
            if let Some(previous) = names.insert(&model.name, index) {
                return Err(Error::Configuration(format!(
                    concat!(
                        "Provider {}: /models/{previous}/name 与 ",
                        "/models/{index}/name 有效名称重复"
                    ),
                    self.name,
                    previous = previous,
                    index = index,
                )));
            }
        }
        Ok(())
    }
    /// 返回稳定的 Provider名/Model名 组合别名，不使用供应商 model 字段
    pub fn model_id(&self, model: &ModelSettings) -> String {
        format!("{}/{}", self.name, model.name)
    }
}
/// 离线校验每个 Provider 的配置、名称唯一性及跨模型故障转移关系。
/// 任一检查失败即返回配置失败，环境凭据读取与网络访问留待实际发送路径。
pub fn validate(providers: &[ProviderSettings]) -> Result<()> {
    let mut names = BTreeSet::new();
    for provider in providers {
        provider.validate()?;
        if !names.insert(&provider.name) {
            return Err(Error::Configuration("Provider名称重复".into()));
        }
    }
    crate::failover::validate(providers)
}
