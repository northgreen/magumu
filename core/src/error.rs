use crate::{FiberId, Snapshot};
use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

/// Errors retain lifecycle identity; missing dependencies are status blockers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    RevisionConflict { expected: u64, actual: u64 },
    InvalidDiscoveryBatch,
    UndeclaredAccess(&'static str),
    InactiveAccess(&'static str),
    StaleActivation,
    TargetChanged,
    UndeclaredProvision(&'static str),
    ProviderConflict(&'static str),
    TypeMismatch(&'static str),
    UnknownFiber(FiberId),
    InvalidParent,
    NotRemovable(FiberId),
    ActivationFailed(String),
    CleanupFailed(String),
    TaskPanicked(String),
    RuntimeClosed,
    TransitionStalled(Snapshot),
    Faulted(Snapshot),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
