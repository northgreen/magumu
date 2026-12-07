//! ACP 宿主薄桥：只负责真实传输、子进程责任及原协调器装配。
//! 官方 SDK 与协议状态机由独立 magumu_acp_module 动态库提供。
pub mod backend;
pub mod component;
pub mod endpoint;
pub mod loader;
mod location;
pub use location::ModuleLocation;
mod serve;
mod stdio;
pub use serve::serve;
