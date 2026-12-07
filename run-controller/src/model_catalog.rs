//! 版本化纯数据模型目录；身份、来源与能力均独立于连接配置。
pub(crate) mod resolution;
use crate::{Error, Result};
pub use magumu_model::model_catalog::{
    CatalogReference, Entry, Metadata, Price, name_schema,
    optional_reference_schema, provider_schema, reference_schema,
    remote_schema, valid_model_name, valid_provider_id, valid_remote_id,
};
pub use resolution::{
    FieldOverride, RawModelDeclaration, ResolvedMetadata, resolve_document,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;
/// 校验目录引用并在第一个斜杠处拆为供应商 ID 与远端模型 ID。
/// 远端模型 ID 可继续包含斜杠；非法身份返回 Configuration。
pub fn split_reference(value: &str) -> Result<(&str, &str)> {
    magumu_model::model_catalog::split_reference(value).map_err(Into::into)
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
impl ModelCatalog {
    /// 加载至多 16 MiB 的常规 UTF-8 JSON 目录，拒绝重复键、未知字段及读取期间变化。
    /// 成功返回前完成版本、摘要与条目校验；读取由模型领域统一执行。
    pub fn load(path: &Path) -> Result<Self> {
        magumu_model::model_catalog::ModelCatalog::load(path)
            .map(Into::into)
            .map_err(Error::from)
    }
    /// 校验版本 1、内容摘要、供应商与模型身份唯一性、正 token 容量及非负有限报价。
    /// 容量和报价中的 null 保持未知，违规由模型领域返回 Configuration。
    pub fn validate(&self) -> Result<()> {
        let value: magumu_model::model_catalog::ModelCatalog =
            self.clone().into();
        value.validate().map_err(Into::into)
    }
    /// 保留条目顺序构造版本 1 目录，并由导入器标识及条目内容生成确定性 SHA-256 修订。
    /// 返回前校验完整目录；相同导入器和条目生成相同修订。
    pub fn new(entries: Vec<Entry>, importer: String) -> Result<Self> {
        magumu_model::model_catalog::ModelCatalog::new(entries, importer)
            .map(Into::into)
            .map_err(Error::from)
    }
}
impl From<magumu_model::model_catalog::ModelCatalog> for ModelCatalog {
    fn from(value: magumu_model::model_catalog::ModelCatalog) -> Self {
        Self {
            version: value.version,
            importer: value.importer,
            revision: value.revision,
            entries: value.entries,
        }
    }
}
impl From<ModelCatalog> for magumu_model::model_catalog::ModelCatalog {
    fn from(value: ModelCatalog) -> Self {
        Self {
            version: value.version,
            importer: value.importer,
            revision: value.revision,
            entries: value.entries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn catalog_conversion_preserves_order_and_revision(
            names in prop::collection::vec("[a-z]{1,12}", 0..20),
            importer in "[a-z]{1,20}",
        ) {
            let entries = names.into_iter().enumerate().map(|(index, name)| Entry {
                provider: "provider".into(),
                model: format!("model/{index}"),
                name: Some(name),
                source: "catalog".into(),
                field_sources: [("context_length".into(), "catalog".into())].into(),
                metadata: Metadata {
                    context_length: Some(8192),
                    max_output_tokens: Some(4096),
                    input_modalities: Some(vec!["text".into(), "image".into()]),
                    tools: Some(index % 2 == 0),
                    reasoning: Some(true),
                    thinking_levels: Some(vec![
                        magumu_model::settings::ThinkingMetadata::Off,
                        magumu_model::settings::ThinkingMetadata::Minimal,
                        magumu_model::settings::ThinkingMetadata::Low,
                        magumu_model::settings::ThinkingMetadata::Medium,
                        magumu_model::settings::ThinkingMetadata::High,
                    ]),
                    cache: Some(false),
                    price: Some(Price {
                        input_usd_per_million: Some(index as f64),
                        output_usd_per_million: Some(index as f64),
                        cache_read_usd_per_million: None,
                        cache_write_usd_per_million: Some(0.0),
                    }),
                },
            }).collect();
            let original = ModelCatalog::new(entries, importer).unwrap();
            let neutral: magumu_model::model_catalog::ModelCatalog = original.clone().into();
            let restored = ModelCatalog::from(neutral.clone());
            prop_assert_eq!(&restored.entries, &original.entries);
            prop_assert_eq!(&restored.revision, &original.revision);
            prop_assert_eq!(&restored.importer, &original.importer);
            prop_assert_eq!(restored.version, original.version);
            prop_assert_eq!(serde_json::to_value(&restored).unwrap(), serde_json::to_value(neutral).unwrap());
            restored.validate().unwrap();
        }
    }
}
