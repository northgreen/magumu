//! 受管服务的公开名义合同。
pub mod catalog;
pub mod context_tools;
pub mod control;
pub mod entities;
pub mod execution;
pub mod execution_observer;
pub mod history;
pub mod history_access;
pub mod inspection;
pub mod instruction_preparation;
pub mod model_directory;
pub mod path_catalog;
pub mod policy;
pub mod role_inspection;
pub mod tool;
pub mod tool_inspection;
pub mod withdrawn_draft;
pub mod workspace;

/// Trusted display refresh and exact message queries for the built-in TUI.
pub mod tui_refresh;
