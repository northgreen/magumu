//! 旧业务wire投影；JSONC默认值、Schema和约束由model::settings唯一持有。
use crate::{ModelTimeouts, Result};
use serde::{Deserialize, Serialize};

/// 供应商连接与模型声明的旧业务投影；解析、默认值与 Schema 委托模型领域。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ProviderSettings",
    into = "magumu_model::ProviderSettings"
)]
pub struct ProviderConfig {
    /// 唯一供应商名，与模型本地名组合成 `provider/name` 调用身份。
    pub name: String,
    /// 宿主选择的 Adapter API type 名称。
    pub adapter: String,
    /// 宿主解析的 Adapter 协议主版本；磁盘配置禁止声明此内部值。
    pub adapter_version: u32,
    /// 交由 Adapter 解释的连接地址，须包含非空白内容。
    pub endpoint: String,
    /// 凭据环境变量名，与 api_key 互斥；首次真实请求时读取。
    pub api_key_env: Option<String>,
    /// 直接凭据或命令凭据源；查询、计数与配置装配仅检查声明。
    pub api_key: Option<crate::credentials::CredentialSource>,
    /// 连接、响应头与响应体空闲的独立毫秒时限。
    pub timeouts: ModelTimeouts,
    /// 首个模型事件发布前适用的重试及阶段超时转移策略。
    pub retry: RetryPolicy,
    /// 同一供应商跨模型与能力共享的请求并发上限，范围为 1..=1024。
    pub max_concurrent: usize,
    /// Adapter 专属纯数据选项对象，由该 Adapter 的 options Schema 校验。
    pub options: serde_json::Value,
    /// 显式模型发现设置；None 关闭发现，发现结果作为待配置候选保存。
    pub discovery: Option<crate::discovery::DiscoverySettings>,
    /// 已解析的模型身份与预算；仅启用发现时允许空列表。
    pub models: Vec<ModelConfig>,
}
/// 已完成目录继承的模型身份、能力和 token 预算的旧业务投影。
/// 输出能力、请求上限与输入预留各自独立，规则由模型领域统一维护。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    from = "magumu_model::ModelSettings",
    into = "magumu_model::ModelSettings"
)]
pub struct ModelConfig {
    /// 模型专属提示词覆盖路径，相对声明配置文件解析；None 按远端身份自动选择。
    pub prompt_file: Option<std::path::PathBuf>,
    /// 工具调用能力；显式 false 拒绝携带工具的模型请求。
    pub tools: Option<bool>,
    /// 元数据确认的推理等级；未知或空列表时拒绝显式推理等级请求。
    pub thinking_levels: Option<Vec<magumu_knowledge::Thinking>>,
    /// 已确认的输入模态；None 仅准入 text，图片要求显式包含 image。
    pub input_modalities: Option<Vec<String>>,
    /// 供应商内的本地模型名，用于组合调用别名，与远端 model 身份分离。
    pub name: String,
    /// 发往供应商的真实模型 ID，须为有效的非空白身份且最多 256 UTF-8 字节。
    pub model: String,
    /// 输入与输出共享的总上下文容量，单位为 token。
    pub context_length: usize,
    /// 最大输出能力，单位为 token；正整数或 null，None 表示能力未知。
    pub max_output_tokens: Option<usize>,
    /// 请求输出上限，单位为 token；正整数或 null，None 回退到最大输出能力。
    /// 两者均未知时由供应商决定；显式上限须落在上下文和已知能力内。
    pub output_limit: Option<usize>,
    /// 输入预算扣除的输出预留，单位为 token；正整数或 null。
    /// None 使用最大输出能力或 4096；上下文扣除预留后须大于 1024。
    /// 此值仅用于输入预算，API 的输出截断参数由 output_limit 决定。
    pub output_reserve: Option<usize>,
    /// 当前 Adapter 的纯数据参数对象，由该 Adapter 的 parameters Schema 校验。
    pub parameters: serde_json::Value,
}
/// 首事件前重试的旧业务投影；发布任一模型事件后停止请求重放。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "magumu_model::RetryPolicy", into = "magumu_model::RetryPolicy")]
pub struct RetryPolicy {
    /// 阶段超时后按序使用的 provider 或 provider/model 目标，单逻辑请求最多转移八次。
    pub failover: Vec<String>,
    /// 包含首次发送的总尝试数；配置省略为 1，null 为无限，正整数限制次数。
    pub max_attempts: Option<u64>,
    /// 首次退避的正整数毫秒数，须小于或等于 max_delay_ms。
    pub initial_delay_ms: u64,
    /// 退避上限毫秒数，最大 3_600_000；退避期间释放请求并发许可。
    pub max_delay_ms: u64,
    /// 默认允许重试的 HTTP 状态码，限定在模型领域支持的可重试集合内。
    pub statuses: Vec<u16>,
    /// 是否允许首个模型事件前的传输错误触发重试。
    pub transport_errors: bool,
    /// 按声明顺序首条命中的覆盖规则，最多 32 条；未命中时使用默认策略。
    pub rules: Vec<super::retry::RetryRule>,
}

macro_rules! settings_schema {
    ($old:ty, $new:ty) => {
        impl schemars::JsonSchema for $old {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                <$new as schemars::JsonSchema>::schema_name()
            }
            fn json_schema(
                generator: &mut schemars::SchemaGenerator,
            ) -> schemars::Schema {
                <$new as schemars::JsonSchema>::json_schema(generator)
            }
        }
    };
}
settings_schema!(ProviderConfig, magumu_model::ProviderSettings);
settings_schema!(ModelConfig, magumu_model::ModelSettings);
settings_schema!(RetryPolicy, magumu_model::RetryPolicy);

impl Default for RetryPolicy {
    fn default() -> Self {
        magumu_model::RetryPolicy::default().into()
    }
}
impl ModelConfig {
    /// 返回有效输入预留 token：显式预留优先，其次最大输出能力，最后为 4096。
    pub fn output_reserve(&self) -> usize {
        magumu_model::ModelSettings::from(self.clone()).output_reserve()
    }
    /// 返回有效请求输出上限 token；显式上限和最大输出能力均缺失时返回 None。
    pub fn output_limit(&self) -> Option<usize> {
        magumu_model::ModelSettings::from(self.clone()).output_limit()
    }
    /// 委托模型领域校验身份、token 预算和参数对象；违规返回 Configuration。
    pub fn validate(&self) -> Result<()> {
        magumu_model::ModelSettings::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
}
impl ProviderConfig {
    /// 离线校验连接声明、凭据互斥、超时、重试、并发及模型唯一性。
    pub fn validate(&self) -> Result<()> {
        magumu_model::ProviderSettings::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
    /// 组合供应商名与模型本地名为 `provider/name`；远端 model ID 保持独立。
    pub fn model_id(&self, model: &ModelConfig) -> String {
        format!("{}/{}", self.name, model.name)
    }
}
pub(crate) fn validate(providers: &[ProviderConfig]) -> Result<()> {
    magumu_model::settings::validate(
        &providers
            .iter()
            .cloned()
            .map(Into::into)
            .collect::<Vec<_>>(),
    )
    .map_err(Into::into)
}
