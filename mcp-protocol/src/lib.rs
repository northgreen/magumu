//! MCP 的严格配置与固定拥有型 DTO；普通宿主只需合同而非 rmcp SDK。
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
