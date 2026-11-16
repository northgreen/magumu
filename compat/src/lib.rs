//! Thread-bound language execution with core-owned lifecycle and inverses.
mod executor;
mod interface;
mod resources;
mod value;

pub use executor::{Effect, Endpoint, LocalExecutor, LocalFuture, LocalUndo};
pub use interface::{Backend, Definition, GuestContext, Interfaces, Loader};
pub use resources::{StreamHandle, StreamSender, TaskHandle};
use std::fmt;
pub use value::Value;

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Core(composition_core::Error),
    Closed,
    UnknownBackend(String),
    UnknownInterface(String),
    Duplicate(String),
    InvalidDefinition(String),
    ValueType(&'static str),
    Script(String),
    Panicked(String),
    ResidualEffects(usize),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl From<composition_core::Error> for Error {
    fn from(value: composition_core::Error) -> Self {
        Self::Core(value)
    }
}
pub(crate) fn core_error(error: Error) -> composition_core::Error {
    match error {
        Error::Core(error) => error,
        other => composition_core::Error::ActivationFailed(other.to_string()),
    }
}
