//! 版本化纯数据模型目录；身份、来源与能力均独立于连接配置。
pub(crate) mod resolution;
use crate::{Error, Result};
pub use magumu_model::model_catalog::{
    name_schema, optional_reference_schema, provider_schema, reference_schema,
    remote_schema, valid_model_name, valid_provider_id, valid_remote_id,
};
pub use resolution::{
    FieldOverride, RawModelDeclaration, ResolvedMetadata, resolve_document,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};
/// 校验目录引用并在第一个斜杠处拆为供应商 ID 与远端模型 ID。
/// 远端模型 ID 可继续包含斜杠；非法身份返回 Configuration。
pub fn split_reference(value: &str) -> Result<(&str, &str)> {
    magumu_model::model_catalog::split_reference(value).map_err(Into::into)
}

/// 可空能力；未知保持 null，价格为 USD/百万 token。
#[derive(
    Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    /// 总上下文容量；未知时不能激活模型。
    #[schemars(range(min = 1))]
    pub context_length: Option<usize>,
    /// 最大输出能力，未知时保持空。
    #[schemars(range(min = 1))]
    pub max_output_tokens: Option<usize>,
    /// 输入模态，例如 text、image；未知时保持空。
    pub input_modalities: Option<Vec<String>>,
    /// 工具调用能力；未知时保持空。
    pub tools: Option<bool>,
    /// 推理能力；未知时保持空。
    pub reasoning: Option<bool>,
    /// 已确认的推理等级；未知时显式请求须报错，绝不猜测或降级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<magumu_knowledge::Thinking>>,
    /// 缓存能力；未知时保持空。
    pub cache: Option<bool>,
    /// USD/百万 token 报价；缺报价仍为未知。
    pub price: Option<Price>,
}
/// 明确币种和单位的原始报价；绝不由缺失值推断免费。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Price {
    /// 美元，每百万输入 token。
    #[schemars(range(min = 0))]
    pub input_usd_per_million: Option<f64>,
    /// 美元，每百万输出 token。
    #[schemars(range(min = 0))]
    pub output_usd_per_million: Option<f64>,
    /// 美元，每百万缓存读取 token。
    #[schemars(range(min = 0))]
    pub cache_read_usd_per_million: Option<f64>,
    /// 美元，每百万缓存写入 token。
    #[schemars(range(min = 0))]
    pub cache_write_usd_per_million: Option<f64>,
}
/// 单条已物化记录；source 指向纯数据来源，禁止放连接或鉴权。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// 原始供应商 ID。
    pub provider: String,
    /// 原始模型 ID，可包含斜杠。
    pub model: String,
    /// 本地展示名，与远端 ID 分离。
    pub name: Option<String>,
    /// 导入来源标识或路径。
    pub source: String,
    /// 逐元数据字段的真实来源；覆盖仅更新实际出现的字段。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, String>,
    /// 可移植元数据，不含 API 兼容参数。
    pub metadata: Metadata,
}
/// 自包含目录；修订和摘要由内容决定，重复导入相同数据保持一致。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelCatalog {
    /// 仅接受版本 1。
    #[schemars(extend("const" = 1))]
    pub version: u32,
    /// 导入器版本。
    pub importer: String,
    /// 内容 SHA-256，同时作为确定性修订。
    pub revision: String,
    /// 声明顺序，禁止字典排序改变选择次序。
    pub entries: Vec<Entry>,
}
/// 启动时读取的目录；相对路径按声明配置文件目录解释。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogReference {
    /// 唯一来源名称，用于诊断。
    #[schemars(schema_with = "name_schema")]
    pub name: String,
    /// 自包含纯 JSON 模型目录路径；不运行来源代码。
    pub path: std::path::PathBuf,
}
impl ModelCatalog {
    /// 加载至多 16 MiB 的常规 UTF-8 JSON 目录，拒绝重复键、未知字段及读取期间变化。
    /// 成功返回前完成版本、摘要与条目校验；读取由模型领域统一执行。
    pub fn load(path: &Path) -> Result<Self> {
        project(
            magumu_model::model_catalog::ModelCatalog::load(path)
                .map_err(Error::from)?,
        )
    }
    /// 校验版本 1、内容摘要、供应商与模型身份唯一性、正 token 容量及非负有限报价。
    /// 容量和报价中的 null 保持未知，违规由模型领域返回 Configuration。
    pub fn validate(&self) -> Result<()> {
        let value: magumu_model::model_catalog::ModelCatalog = project(self)?;
        value.validate().map_err(Into::into)
    }
    /// 保留条目顺序构造版本 1 目录，并由导入器标识及条目内容生成确定性 SHA-256 修订。
    /// 返回前校验完整目录；相同导入器和条目生成相同修订。
    pub fn new(entries: Vec<Entry>, importer: String) -> Result<Self> {
        project(
            magumu_model::model_catalog::ModelCatalog::new(
                project(entries)?,
                importer,
            )
            .map_err(Error::from)?,
        )
    }
}
fn project<T: serde::Serialize, U: serde::de::DeserializeOwned>(
    value: T,
) -> Result<U> {
    serde_json::from_value(serde_json::to_value(value)?).map_err(Into::into)
}
