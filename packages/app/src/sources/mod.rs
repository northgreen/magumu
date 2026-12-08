//! 配置分层、可信指令快照与来源查询的应用边界
//!
//! ConfigSnapshot 保存启动配置；InstructionStore 独占指令发布权
//! 文件系统副作用发生在 load/reload 或首次作用域准备；已发布快照查询不读盘
pub mod commands;
mod configuration;
pub mod context;
pub(crate) mod files;
pub(crate) mod formats;
mod instructions;
mod keymap;
/// 显式本地化资源的来源与可信文件读取。
pub mod localization;
/// 显式旧产品数据迁移，默认只预览。
pub mod migration;
pub mod model_prompts;
mod paths;
mod selection;
pub use keymap::load_keymap;
pub mod prompts;
pub mod reader;
pub mod service;
pub mod skills;
/// 绑定项目身份与来源快照的启动信任记录。
pub mod trust;

pub(crate) use configuration::resolve_paths as resolve_config_paths;
pub use configuration::{
    ConfigSelection, ConfigSnapshot, ConfigSource, load_config,
};
pub use files::{SourceError, SourceErrorKind, SourceResult};
pub use instructions::{InstructionLoader, InstructionStore, ProjectScope};
pub use paths::{Platform, UserDirectories};

/// 所有用户输入文件统一限制为 2 MiB；指令累计上限另计。
pub const FILE_LIMIT: usize = crate::configuration::Config::SOURCE_LIMIT;
