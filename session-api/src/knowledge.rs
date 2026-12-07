//! 知识查询的已授权结果数据。
use crate::SourceRef;
use composition_compat::ComponentValue;
use magumu_knowledge as knowledge;
use serde::{Deserialize, Serialize};
/// 实时原文授权后的档案命中，preview 不作为全文能力凭据
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.archive_hit", version = 1)]
pub struct ArchiveHit {
    /// 知识档案的完整来源身份
    pub source: knowledge::SourceRef,
    /// 会话档案可无损转回的 agent 来源，Git 档案为 None
    pub agent_source: Option<SourceRef>,
    /// 档案来源类别标签
    pub kind: String,
    /// 有界正文预览
    pub preview: String,
}
/// 已授权、已排除当前可见内容的检索页；事实和原文使用不同主体
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.search_page", version = 1)]
pub struct SearchPage {
    /// 可共享事实/意图/问答条目
    pub entries: Vec<knowledge::Entry>,
    /// 当前原文主体可读的档案命中
    pub hits: Vec<ArchiveHit>,
    /// 有更多结果时的下一偏移
    pub next_offset: Option<u64>,
}
