//! 旧元数据wire投影；声明解析和来源解析仅在模型领域执行。
use crate::Result;
pub use magumu_model::model_catalog::{FieldOverride, RawModelDeclaration};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedMetadata {
    pub metadata: super::Metadata,
    pub sources: BTreeMap<String, String>,
}
pub fn resolve_document(
    document: &mut serde_json::Value,
) -> Result<BTreeMap<String, ResolvedMetadata>> {
    let metadata = magumu_model::model_catalog::resolve_document(document)?;
    serde_json::from_value(serde_json::to_value(metadata)?).map_err(Into::into)
}
