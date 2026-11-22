//! Thread-bound language execution with core-owned lifecycle and inverses.
extern crate self as composition_compat;
pub mod assembly;
mod binding;
mod containers;
mod contract;
mod descriptor;
pub use descriptor::ContractDescriptor;
mod convert;
mod data;
mod grant;
pub use binding::{ClientBinding, Dependency};
pub use data::{Bytes, Data};
pub use grant::CapabilityGrant;
mod executor;
mod interface;
mod json;
mod kernel;
pub mod language;
pub use json::{json_decode, json_encode};
mod object;
pub use composition_compat_macros::{ComponentValue, component_interface, native_interface};
pub use convert::{ComponentValue, ExportObject, ObjectRef, TypedEffect};
pub use kernel::Kernel;
mod resources;
mod value;
pub use contract::{Contract, InterfaceId, Method, Shape};
pub use object::Object;

pub use executor::{
    Effect, Endpoint, LocalDispatcher, LocalExecutor, LocalFuture, LocalUndo, active_context,
    in_context,
};
pub use interface::{Backend, Definition, GuestContext, Interfaces, Loader};
pub use resources::{StreamHandle, StreamSender, TaskHandle};
use std::fmt;
pub use value::{Value, ValueMap};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Committed { instance: u64, detail: String },
    CapabilityRevoked,
    RevisionConflict { expected: u64, actual: u64 },
    InvalidOperation(String),
    NativeAbi(i32),
    NativeProtocol(String),
    NativeRemote(String),
    UnsupportedAbi(u32),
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
    InvalidContract(String),
    ContractMismatch(String),
    UnknownMethod(String),
    InvalidValue { path: String, expected: String },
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
