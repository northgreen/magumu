//! 应用边界服务：配置与指令来源，以及按仓库身份隔离的知识库
//!
//! 运行时与界面状态分别由 agent/host 和 TUI 持有；本库只提供宿主装配入口
pub mod acp_module;
/// 群协作的用户命令与组件自有视图。
pub mod collaboration_commands;
pub mod configuration;
pub mod distribution;
pub mod knowledge;
/// MCP服务器的可信启动和用户管理命令。
pub mod mcp;
pub mod model_catalog;
/// 显式模型发现与离线候选命令
pub mod model_discovery;
pub mod sources;
pub mod tool_runtime;
