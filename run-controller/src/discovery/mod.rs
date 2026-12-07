//! Adapter 声明的可选发现能力；候选不携带猜测预算，不进入 Models。
//! 启动可读独立缓存；只有调用 refresh 才允许联网。
use crate::{Error, Result};
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};

pub mod cache;
pub mod protocol;
mod service;
pub use service::refresh;

/// 显式发现地址和全遍历限额；所有页合计受字节、条目与页数限制。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(
    from = "magumu_model::discovery::DiscoverySettings",
    into = "magumu_model::discovery::DiscoverySettings"
)]
#[component_value(name = "agent.discovery_settings", version = 1)]
pub struct DiscoverySettings {
    /// 完整列表 endpoint；不从 Provider.endpoint 替换路径。
    pub endpoint: String,
    /// 所有页响应体的合计字节上限，1..=16MiB。
    pub max_bytes: u32,
    /// 所有页原始条目上限（包含重复 ID），1..=100000。
    pub max_entries: u32,
    /// 页数上限，1..=1000；有后续页但达到限额时整体失败。
    pub max_pages: u32,
}
impl Default for DiscoverySettings {
    fn default() -> Self {
        magumu_model::discovery::DiscoverySettings::default().into()
    }
}
impl schemars::JsonSchema for DiscoverySettings {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <magumu_model::discovery::DiscoverySettings as schemars::JsonSchema>::schema_name()
    }
    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <magumu_model::discovery::DiscoverySettings as schemars::JsonSchema>::json_schema(generator)
    }
}
impl DiscoverySettings {
    /// 校验显式发现地址和全遍历字节、条目、页数限额，复用模型领域规则。
    pub fn validate(&self) -> Result<()> {
        magumu_model::discovery::DiscoverySettings::from(self.clone())
            .validate()
            .map_err(Into::into)
    }
}

/// 待配置候选；ID 原样保留，无上下文/输出/价格的虚构默认值。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.discovered_model", version = 1)]
pub struct Candidate {
    /// 服务器报告的远端模型 ID，不等于本地模型别名。
    pub id: String,
}

/// 一次完整遍历的结果；永远不直接发布模型服务。
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "agent.discovery_candidates", version = 1)]
pub struct Candidates {
    /// 去重后按服务端首次出现顺序保存的待配置候选。
    pub models: Vec<Candidate>,
    /// 实际读取的页数。
    pub pages: u32,
}
impl Candidates {
    /// 校验来自任意语言 Adapter 或磁盘缓存的候选，不接受未知预算或控制字符。
    pub fn validate(&self, settings: &DiscoverySettings) -> Result<()> {
        let mut ids = std::collections::BTreeSet::new();
        let mut bytes = 0usize;
        if self.pages == 0
            || self.pages > settings.max_pages
            || self.models.len() > settings.max_entries as usize
        {
            return Err(Error::Protocol("发现候选超过页数或条目限额".into()));
        }
        for model in &self.models {
            bytes += model.id.len();
            if model.id.trim().is_empty()
                || model.id.len() > 256
                || model.id.chars().any(char::is_control)
                || crate::credentials::redact(&model.id) != model.id
                || !ids.insert(&model.id)
                || bytes > settings.max_bytes as usize
            {
                return Err(Error::Protocol("发现候选ID或大小无效".into()));
            }
        }
        Ok(())
    }
}
