//! Live permission evaluation over the shared session data contract.
use crate::{Id, Permission};
pub mod commands;
mod domains;
mod matcher;
mod policy;
pub(crate) use policy::PolicyMatcher;
#[cfg(test)]
mod role_tests;
#[cfg(test)]
mod tests;
pub use magumu_session_api::permission::{
    Audit, DenialKind, DenialSource, PermissionDenied,
};
pub use magumu_tools_provider::permission::{
    Condition, Effect, Field, FieldTest, Rule, Scalar,
};
pub use matcher::{CompiledRules, Decision, RuleMatch};

pub(crate) trait PermissionDeniedExt {
    fn error(kind: DenialKind, revision: u64) -> crate::Error;
}
impl PermissionDeniedExt for PermissionDenied {
    fn error(kind: DenialKind, revision: u64) -> crate::Error {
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
