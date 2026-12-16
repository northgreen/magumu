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

/// Exact archived result to resolve under a previously granted identity.
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.history_tool_lookup", version = 1)]
pub struct HistoryToolLookup {
    /// Expected live session and authorization revisions.
    pub grant: HistoryReadGrant,
    /// Tool result entry, including its original call anchor.
    pub result: SourceEntry,
}

/// Internal result and call owner for the endpoint's final access check.
#[derive(Clone, Debug)]
pub struct HistoryToolRecord {
    /// Exact live source entry declaring the call.
    pub owner: SourceEntry,
    /// Original execution, including registration identity and typed error.
    pub execution: crate::ToolExecution,
}

/// Maximum number of loaded sources in one tool-presentation request.
pub const MAX_TOOL_PRESENTATION_SOURCES: usize = 32;

/// Resolve display data only for sources already loaded in one window.
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.history_tool_presentations", version = 1)]
pub struct HistoryToolPresentations {
    /// Expected live session and authorization revisions.
    pub grant: HistoryReadGrant,
    /// Exact loaded entries, in response order.
    pub sources: Vec<SourceEntry>,
}

/// Bounded display data from a verified call owner, not an execution record.
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "agent.history_tool_presentation", version = 1)]
pub struct HistoryToolPresentation {
    /// Exact call owner, which can be outside the visible window.
    pub owner: SourceEntry,
    /// Run shared by the owner and result.
    pub run: Id,
    /// Registered call name.
    pub name: String,
    /// Exact arguments encoded as JSON when they fit the preview budget.
    pub arguments: Option<String>,
}
