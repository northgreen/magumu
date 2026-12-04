//! 旧业务协议到独立模型服务的显式边界。
mod business;
mod replay;
pub use business::*;
pub use replay::ModelReplay;
pub(crate) use replay::replay_domain;
pub(crate) mod token_estimate;
use crate::Result;
pub(crate) mod discovery;
pub(crate) mod dto;
pub(crate) mod factory;
pub(crate) mod factory_cache;
mod factory_creation;
pub(crate) mod factory_pool;
pub(crate) mod failure;
pub(crate) mod http;
pub(crate) mod service;
pub(crate) mod settings;

#[cfg(test)]
mod after_send_tests;
#[cfg(test)]
mod dto_tests;
