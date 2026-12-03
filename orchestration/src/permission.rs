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
    HardBoundary,
    FieldRule,
    Human,
    Stale,
    Generation,
}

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
    Agent,
    Workspace,
    Role,
    User,
    Tool,
    Hard,
    Human,
    State,
    Generation,
}
impl DenialSource {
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
    pub kind: DenialKind,
    pub revision: u64,
    pub rule: Option<String>,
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
#[derive(
    Clone, Debug, Serialize, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "agent.permission_audit", version = 1)]
pub struct Audit {
    pub agent: Id,
    pub run: Id,
    pub call: String,
    pub tool: String,
    pub permission: Permission,
    pub revision: u64,
    pub decision: String,
    pub source: String,
    pub rule: Option<String>,
}
