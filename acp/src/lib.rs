//! ACP v1 连接边界；业务执行复用现有 Coordinator。
//!
//! SDK 的 Send 回调通过有界通道与 LocalSet 中的宿主交互。
//! 每个连接只访问自身创建的会话，连接关闭后排空其真实 Run。
pub mod backend;
mod bridge;
mod callbacks;
pub mod component;
mod prompt;
mod provider;
mod remote;
mod transport;

pub use provider::{serve, serve_stdio};
