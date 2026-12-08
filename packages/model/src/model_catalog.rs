//! 版本化纯数据模型目录；身份、来源与能力均独立于连接配置。
mod identity;
pub(crate) mod resolution;
use crate::{Error, Result};
pub use identity::{
    name_schema, optional_reference_schema, provider_schema, reference_schema,
    remote_schema, split_reference, valid_model_name, valid_provider_id,
    valid_remote_id,
};
pub use resolution::{
    FieldOverride, RawModelDeclaration, ResolvedMetadata, resolve_document,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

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
    pub thinking_levels: Option<Vec<crate::settings::ThinkingMetadata>>,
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
    /// 读取有界、常规 UTF-8 JSON；拒绝重复键和未知字段。
    pub fn load(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
            return Err(Error::Configuration("目录须为常规文件".into()));
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // 路径检查后即使被换成FIFO，也不得等待对端而挂住离线配置检查。
            options.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC);
        }
        let file = options.open(path)?;
        let before = file.metadata()?;
        if !before.is_file() || before.len() > 16 * 1024 * 1024 {
            return Err(Error::Configuration(
                "模型目录须为有界常规文件".into(),
            ));
        }
        use std::io::Read;
        let mut bytes = Vec::new();
        (&file).take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(Error::Configuration("模型目录超过16MiB".into()));
        }
        let after = file.metadata()?;
        if before.len() != after.len()
            || before.modified().ok() != after.modified().ok()
        {
            return Err(Error::Configuration("模型目录在读取期间改变".into()));
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Configuration("目录须为UTF-8".into()))?;
        let catalog: Self =
            serde_json::from_value(crate::settings::parse_document(text)?)
                .map_err(|_| {
                    Error::Configuration("模型目录结构或字段类型无效".into())
                })?;
        catalog.validate()?;
        Ok(catalog)
    }
    /// 验证身份唯一、预算、价格与内容摘要。
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || self.revision != self.digest()? {
            return Err(Error::Configuration("目录版本或摘要无效".into()));
        }
        let mut ids = BTreeSet::new();
        for entry in &self.entries {
            if !valid_provider_id(&entry.provider) {
                return Err(Error::Configuration("目录供应商身份无效".into()));
            }
            split_reference(&format!("{}/{}", entry.provider, entry.model))?;
            if !ids.insert((&entry.provider, &entry.model)) {
                return Err(Error::Configuration("目录模型身份重复".into()));
            }
            entry.metadata.validate()?;
        }
        Ok(())
    }
    /// 从完整记录生成确定性快照。
    pub fn new(entries: Vec<Entry>, importer: String) -> Result<Self> {
        let mut catalog = Self {
            version: 1,
            importer,
            revision: String::new(),
            entries,
        };
        catalog.revision = catalog.digest()?;
        catalog.validate()?;
        Ok(catalog)
    }
    fn digest(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&(&self.importer, &self.entries))?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
}
impl Metadata {
    fn validate(&self) -> Result<()> {
        if self.context_length == Some(0) || self.max_output_tokens == Some(0) {
            return Err(Error::Configuration("目录模型预算无效".into()));
        }
        if let Some(price) = &self.price {
            for value in [
                price.input_usd_per_million,
                price.output_usd_per_million,
                price.cache_read_usd_per_million,
                price.cache_write_usd_per_million,
            ]
            .into_iter()
            .flatten()
            {
                if !value.is_finite() || value < 0.0 {
                    return Err(Error::Configuration("目录价格无效".into()));
                }
            }
        }
        Ok(())
    }
}
