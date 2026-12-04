//! 旧元数据wire投影；声明解析和来源解析仅在模型领域执行。
use crate::Result;
pub use magumu_model::model_catalog::{FieldOverride, RawModelDeclaration};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
/// 模型声明完成目录继承及显式覆盖后的能力快照与逐字段来源。
/// 此投影仅含纯数据元信息，连接设置和凭据归当前供应商管理。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedMetadata {
    /// 解析后的有效元数据；可空能力继续以 None 表示未知。
    pub metadata: super::Metadata,
    /// 元数据字段名到实际配置或目录来源的映射，供 inspect 追溯覆盖依据。
    pub sources: BTreeMap<String, String>,
}
/// 在原文档内物化模型声明，并返回按 `provider/name` 索引的元数据及来源。
/// 委托模型领域读取目录和解析一跳引用：缺省继承，显式 null 按字段契约清空或回退。
/// 目录身份冲突、引用缺失及非法声明会产生错误；远端模型 ID 保持原声明身份。
pub fn resolve_document(
    document: &mut serde_json::Value,
) -> Result<BTreeMap<String, ResolvedMetadata>> {
    let metadata = magumu_model::model_catalog::resolve_document(document)?;
    serde_json::from_value(serde_json::to_value(metadata)?).map_err(Into::into)
}
