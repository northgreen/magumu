//! Role-scoped, local multi-agent execution and observable dispatch.
mod config;
mod context;
mod coordinator;
mod journal;
mod lua;
mod model;
mod runner;
mod schema;
mod tools;
mod types;
mod workspace;

pub use config::*;
pub use context::*;
pub use coordinator::*;
pub use journal::*;
pub use lua::*;
pub use model::*;
use serde::{Deserialize, Serialize};
pub use tools::*;
pub use types::*;
pub use workspace::*;

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "detail")]
pub enum Error {
    Configuration(String),
    Unknown(String),
    Conflict { expected: u64, actual: u64 },
    InvalidTransition(String),
    PermissionDenied(String),
    ToolUnavailable(String),
    InvalidArguments(String),
    InvalidOutput(String),
    ContextBudgetExceeded,
    Cancelled,
    Model(String),
    Io(String),
    Protocol(String),
    Interrupted,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Configuration(e.to_string())
    }
}
