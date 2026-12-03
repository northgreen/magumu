//! MCP 的严格配置与固定拥有型 DTO；普通宿主只依赖合同，rmcp SDK 留在协议边缘。
#![deny(missing_docs)]
pub mod declaration;
pub mod identity;
pub mod material;
pub mod oauth;
pub mod service;
mod settings;
pub use settings::{
    Connection, HttpSettings, Lifecycle, ServerSettings, Settings,
    StdioSettings,
};
