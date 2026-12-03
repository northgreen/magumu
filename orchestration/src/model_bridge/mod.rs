//! 旧业务协议到独立模型服务的显式边界。
mod business;
mod replay;
pub use business::*;
pub use replay::ModelReplay;
pub(crate) use replay::replay_domain;
pub(crate) mod token_estimate;
use crate::{Error, Result};
use business::wire_name;
use serde_json::{Value, json};
pub(crate) mod discovery;
pub(crate) mod dto;
pub(crate) mod failure;
pub(crate) mod http;
pub(crate) mod service;
pub(crate) mod settings;

#[cfg(test)]
mod after_send_tests;
