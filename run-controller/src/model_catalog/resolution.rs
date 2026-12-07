//! 模型声明与来源解析由模型领域统一执行。
use crate::Result;
pub use magumu_model::model_catalog::{
    FieldOverride, RawModelDeclaration, ResolvedMetadata,
};
use std::collections::BTreeMap;
/// 在原文档内物化模型声明，并返回按 `provider/name` 索引的元数据及来源。
/// 委托模型领域读取目录和解析一跳引用：缺省继承，显式 null 按字段契约清空或回退。
/// 目录身份冲突、引用缺失及非法声明会产生错误；远端模型 ID 保持原声明身份。
pub fn resolve_document(
    document: &mut serde_json::Value,
) -> Result<BTreeMap<String, ResolvedMetadata>> {
    magumu_model::model_catalog::resolve_document(document).map_err(Into::into)
}
