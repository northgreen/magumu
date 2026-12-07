//! Pure task graph, budget, completion and review decisions.
//! Runtime leases, cancellation and durable publication belong to the host.

mod budget;
mod commands;
mod completion;
mod decision;
mod exit;
mod graph;
mod review;
mod review_plan;
mod split;
mod transition;

#[cfg(test)]
mod lifecycle_tests;

#[cfg(test)]
mod review_plan_tests;

pub use budget::*;
pub use commands::*;
pub use completion::*;
pub use decision::*;
pub use exit::*;
pub use graph::*;
pub use review::*;
pub use review_plan::*;
pub use split::*;
pub use transition::*;

use magumu_session_api::*;

/// Task rule failure; the host maps variants to its public error contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Invalid command arguments.
    InvalidArguments(String),
    /// Requested state transition is invalid.
    InvalidTransition(String),
    /// Referenced role or agent does not exist.
    Unknown(String),
    /// Visible collaboration membership rejected the reviewer.
    Collaboration(magumu_session_api::collaboration::Failure),
    /// Execution has lost its admission.
    Cancelled,
    /// Budget admission would exceed the named dimension.
    TaskBudgetExceeded(TaskBudgetDimension),
    /// Completion identity or state check failed.
    TaskCompletionRejected(TaskCompletionRejection),
    /// The selected model cannot submit task completion.
    TaskCompletionUnavailable(String),
}

/// Result of a task domain operation.
pub type Result<T> = std::result::Result<T, Failure>;

/// Host cancellation requested after a candidate is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelRequest {
    /// Actual execution to cancel and drain.
    pub run: Id,
}

/// Publication request, acknowledged by the host's journal barrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishRequest {
    /// Snapshot changed and must be checkpointed.
    Changed,
}

fn invalid(message: &str) -> Failure {
    Failure::InvalidTransition(message.into())
}

impl From<Failure> for magumu_session_api::Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::InvalidArguments(reason) => Self::InvalidArguments(reason),
            Failure::InvalidTransition(reason) => {
                Self::InvalidTransition(reason)
            }
            Failure::Cancelled => Self::Cancelled,
            Failure::Unknown(name) => Self::Unknown(name),
            Failure::Collaboration(reason) => Self::Collaboration(reason),
            Failure::TaskBudgetExceeded(dimension) => {
                Self::TaskBudgetExceeded(dimension)
            }
            Failure::TaskCompletionRejected(reason) => {
                Self::TaskCompletionRejected(reason)
            }
            Failure::TaskCompletionUnavailable(model) => {
                Self::TaskCompletionUnavailable(model)
            }
        }
    }
}
