//! 图表的拥有型协议、输入准入和进程隔离；本库没有任何布局实现。
//!
//! 宿主只链接此层；Figurehead 与具体 Mermaid 布局留在独立 worker。
#![deny(missing_docs)]
mod complexity;
mod data;
#[doc(hidden)]
pub mod platform;
mod validation;
pub use data::{Failure, Options, Reply, Request, Row};
pub use validation::{MAX_SOURCE, validate, validate_grid};

/// 与发布 worker 同版的布局缓存身份；不是可执行布局代码。
pub const BACKEND: &str = "figurehead/ba20125c/cell-flowchart-v2/structure-v2";
/// 宿主和 worker 的固定字节握手，继续保持既有协议身份。
pub const PROTOCOL: &str = "NEXT-DIAGRAM/1\n";
