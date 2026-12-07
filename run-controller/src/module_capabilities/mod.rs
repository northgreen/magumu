//! 可选模块的类型化宿主能力；权威资源始终留在原 Application。
//!
//! 能力由可信组合根显式装配和授予，portable inputs 只接收公开契约的
//! ServiceRef。模块不能借此发现宿主全局目录或建立第二个组合内核。
pub mod attachments;
pub mod audit;
mod audit_session;
pub mod cancellation;
mod candidate_session;
pub mod capabilities;
pub mod coordinator;
mod coordinator_session;
pub mod execution;
mod tool_session;
pub mod tools;
