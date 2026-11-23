//! Dynamic composition for trusted, cooperative in-process components.
//!
//! Effects are reclaimed explicitly with [`Runtime::retire`] or
//! [`Runtime::shutdown`]. Dropping a handle does not cancel an in-flight effect.
//! See the crate README for the recovery boundary and service obligations.
#![doc = include_str!("../README.md")]
mod coeffect;
mod context;
mod effect;
mod error;
mod fiber;
mod id;
mod key;
pub mod module;
mod publication;
mod runtime;

pub use coeffect::{Metadata, Operation, View};
pub use context::{ActivationOwner, CallLease, Context};
pub use effect::{BoxFuture, Effect, Step, Undo};
pub use error::{Error, Result};
pub use fiber::{Blocker, FiberState, Snapshot, Status};
pub use id::{BindingId, FiberId, RealmId};
pub use key::{Key, ServiceKey};
pub use module::{Activation, Component, ComponentSpec};
pub use publication::{Publication, PublicationResource};
pub use runtime::{DiscoveryChange, DiscoveryCommit, Runtime};
