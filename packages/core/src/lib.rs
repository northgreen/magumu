//! 可信合作式进程内组件的动态组合内核
//!
//! 单写者协调器拥有依赖、激活代次及回执，用户future在独立任务执行。
//! [`Runtime::retire`]只确认接受退役；通过[`Runtime::settle`]或
//! [`Runtime::settle_timeout`]观察排空，[`Runtime::shutdown`]等待全部退役。
//! 丢弃句柄不取消在途副作用。README说明恢复边界与可信适配器义务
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
pub use publication::{
    LocalPublicationDomain, Publication, PublicationDomain, PublicationResource,
};
pub use runtime::{DiscoveryChange, DiscoveryCommit, Runtime};
