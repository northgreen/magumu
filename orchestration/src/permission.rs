//! Live permission evaluation and business audit; rule data belongs to tools-provider.
pub mod commands;
mod domains;
mod matcher;
mod policy;
pub(crate) use policy::PolicyMatcher;
#[cfg(test)]
mod role_tests;
#[cfg(test)]
mod tests;
use crate::{Id, Permission};
use composition_compat::{ComponentValue, PortableValue};
pub use magumu_tools_provider::permission::{
    Condition, Effect, Field, FieldTest, Rule, Scalar,
};
pub use matcher::{CompiledRules, Decision, RuleMatch};
use serde::{Deserialize, Serialize};

/// 工具执行实时授权失败的分类；自动批准仅替代 Ask，硬边界继续生效。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.permission_denial_kind", version = 1)]
pub enum DenialKind {
    /// 工具可见性、角色能力或祖先权限上限等硬边界拒绝执行。
    HardBoundary,
    /// 当前有效字段权限规则明确拒绝本次调用。
    FieldRule,
    /// 可信用户拒绝了精确工具与参数的确认请求。
    Human,
    /// 实时能力选择、冻结工具或自动授权来源已失效。
    Stale,
    /// 工具注册代次变化，旧快照无法授权当前同名工具。
    Generation,
}

/// 拒绝决定的来源域；与失败分类共同用于诊断与审计。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "agent.permission_denial_source", version = 2)]
pub enum DenialSource {
    /// 当前 Agent 的专属字段权限策略。
    Agent,
    /// 当前工作区的字段权限策略。
    Workspace,
    /// 角色域中的字段权限策略，包括受约束的祖先角色域。
    Role,
    /// 用户层字段权限策略。
    User,
    /// 当前注册代次的工具默认字段权限策略。
    Tool,
    /// 执行权限的硬边界。
    Hard,
    /// 可信用户的人工决定。
    Human,
    /// 已失效的执行授权状态或能力选择。
    State,
    /// 与授权快照冲突的工具注册代次。
    Generation,
}
impl DenialSource {
    /// 返回固定的小写来源标签，供审计和诊断共用。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Workspace => "workspace",
            Self::Role => "role",
            Self::User => "user",
            Self::Tool => "tool",
            Self::Hard => "hard",
            Self::Human => "human",
            Self::State => "state",
            Self::Generation => "generation",
        }
    }
}
impl From<&str> for DenialSource {
    fn from(source: &str) -> Self {
        match source {
            "agent" => Self::Agent,
            "workspace" => Self::Workspace,
            "role" => Self::Role,
            "user" => Self::User,
            "tool" => Self::Tool,
            "human" => Self::Human,
            "state" => Self::State,
            "generation" => Self::Generation,
            _ => Self::Hard,
        }
    }
}
/// 某次授权拒绝的结构化事实；执行边缘以实时状态重新核验权限。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.permission_denied", version = 1)]
pub struct PermissionDenied {
    /// 拒绝原因分类，区分策略、人工、失效状态与工具代次冲突。
    pub kind: DenialKind,
    /// 作出该决定时的权限修订，用于识别旧决定与当前策略的差异。
    pub revision: u64,
    /// 命中的字段规则 ID；硬边界、人工或状态拒绝可为 None。
    pub rule: Option<String>,
    /// 作出拒绝决定的策略域或执行边界。
    pub source: DenialSource,
}
impl PermissionDenied {
    pub(crate) fn error(kind: DenialKind, revision: u64) -> crate::Error {
        let source = match kind {
            DenialKind::Human => "human",
            DenialKind::Stale => "state",
            DenialKind::Generation => "generation",
            _ => "hard",
        };
        crate::Error::PermissionRejected(Self {
            kind,
            revision,
            rule: None,
            source: source.into(),
        })
    }
}
/// 工具授权决定的业务审计记录；调用身份须与 Run 共同解释。
/// 此记录保存决定依据，后续执行仍须重查实时角色、租约与工具代次。
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.permission_audit", version = 1)]
pub struct Audit {
    /// 发起本次工具调用的 Agent 业务 ID。
    pub agent: Id,
    /// 本次授权所属的真实 Run ID。
    pub run: Id,
    /// 本轮供应商调用 ID，跨 Run 可复用。
    pub call: String,
    /// 参与授权检查的精确工具名。
    pub tool: String,
    /// 本次调用要求的权限类别。
    pub permission: Permission,
    /// 作出授权决定时的权限修订。
    pub revision: u64,
    /// 本次授权结果的审计标签。
    pub decision: String,
    /// 决定来源的审计标签，指明规则域或授权途径。
    pub source: String,
    /// 命中规则的稳定 ID；未由规则产生决定时可为 None。
    pub rule: Option<String>,
}
