//! agent能力的组件装配和受管客户端，业务状态仍由Coordinator单写
pub mod adapter;
pub mod catalog;
pub mod context;
pub mod context_tools;
pub mod control;
pub mod coordinator;
pub mod inspection;
pub mod journal;
pub mod model;
pub mod model_budget;
pub mod model_directory;
pub mod path_catalog;
pub mod policy;
pub mod provider_budget;
pub mod providers;
pub mod tool;
pub mod workspace;
