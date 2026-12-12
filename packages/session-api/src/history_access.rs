//! 单页历史读取的实时宿主核验数据。
use crate::{Id, SourceEntry};
use composition_compat::{ComponentValue, PortableValue};

/// 当前 Agent 的会话身份及可见性修订。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "agent.history_read_grant", version = 1)]
pub struct HistoryReadGrant {
    /// 读取所属 Agent。
    pub agent: Id,
    /// 当前会话身份。
    pub session: Id,
    /// 持久来源项目。
    pub project: String,
    /// 会话上下文修订。
    pub context_revision: u64,
    /// 当前授权策略修订。
    pub policy_revision: u64,
}

/// 有界读取请求，来源身份由原单写者逐项核验。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.history_read_check", version = 1)]
pub struct HistoryReadCheck {
    /// 初次读取时只提供 Agent；后续页携带上次核验的身份。
    pub agent: Id,
    /// 续读绑定的会话及修订。
    pub expected: Option<HistoryReadGrant>,
    /// 本页涉及的原始来源，允许初次定位时为空。
    pub sources: Vec<SourceEntry>,
}
