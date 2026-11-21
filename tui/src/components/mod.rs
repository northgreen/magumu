//! TUI组件服务；绘制只读Desktop，交互和扩展通过受管能力更新
mod action_dispatch;
pub mod action_registry;
mod buffer;
pub mod content;
pub(crate) mod desktop;
mod desktop_service;
pub mod document;
pub mod keymap;
mod keymap_buffer;
mod snapshot;
pub use document::{
    Document, DocumentBlock, DocumentItem, DocumentLine, DocumentSpan, DocumentStyle,
};
pub mod appearance;
mod authority;
mod bridge;
mod builtin_commands;
pub mod command_registry;
pub mod completion;
mod control;
pub mod editor;
mod input;
mod providers;
mod scene_actions;
pub mod surface;
mod terminal;
pub mod theme_provider;
pub mod tool_presenters;
mod window;
mod workspace;
pub use bridge::AgentBridge;
pub use desktop::{DesktopSession, InputAction, InputReply, desktop_contract};
pub use snapshot::{
    BufferSnapshot, DesktopSnapshot, DocumentLayoutSnapshot, TabSnapshot, WindowSnapshot,
};
pub use terminal::TerminalClient;
