//! TUI组件服务；绘制只读Desktop，交互和扩展通过受管能力更新
mod action_data;
mod action_dispatch;
pub mod action_registry;
pub(crate) mod argument_completion;
pub(crate) mod btw_views;
mod buffer;
pub mod content;
mod content_data;
pub(crate) mod data_tree;
pub(crate) mod desktop;
mod desktop_service;
pub mod document;
pub(crate) mod history_pages;
pub mod keymap;
mod keymap_buffer;
mod shape_data;
mod snapshot;
mod stream_events;
pub(crate) use stream_events::buffer as buffer_stream_event;
mod ui_draft;
pub use document::{
    Document, DocumentBlock, DocumentItem, DocumentLine, DocumentSpan,
    DocumentStyle,
};
pub mod appearance;
mod authority;
mod bridge;
mod builtin_commands;
pub mod clipboard;
pub mod command_registry;
pub mod completion;
mod control;
#[cfg(test)]
pub(crate) use control::groups::schedule as schedule_group_test;
pub mod editor;
mod events;
pub mod group_control;
mod input;
mod input_data;
pub mod instruction_inspector;
mod notify;
mod providers;
mod registrations;
pub(crate) use registrations::{OwnedRegistration, Registrations};
mod scene_actions;
pub mod surface;
mod terminal;
pub mod theme_provider;
pub mod theme_registry;
pub mod tool_presenters;
pub(crate) mod vcs_status;
mod window;
mod workspace;
pub use bridge::AgentBridge;
// 对外只重导出公开能力及生成客户端，不公开Desktop受限控制面和内部Authority
pub use buffer::{
    BufferService as BufferInterface, BufferServiceClient as BufferClient,
};
pub use desktop::{
    CacheUsage, DesktopSession, InputAction, InputReply, desktop_contract,
};
pub use desktop_service::{
    DesktopApi as DesktopInterface, DesktopApiClient as DesktopClient,
};
pub use desktop_service::{ImageImport, ImageImportClient};
pub use notify::{NotificationRequest, Notify, NotifyClient, NotifyLevel};
pub use snapshot::{
    BufferSnapshot, DesktopSnapshot, DocumentLayoutSnapshot, TabSnapshot,
    WindowSnapshot,
};
pub use surface::{Surface as SurfaceInterface, SurfaceClient};
pub use terminal::TerminalClient;
pub use window::Split as WindowSplit;
pub use window::{
    WindowService as WindowInterface, WindowServiceClient as WindowClient,
};
