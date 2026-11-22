//! 文件系统副作用只在显式 load/reload 边界发生；查询不会重新读盘。
pub mod commands;
mod configuration;
pub mod context;
pub(crate) mod files;
mod instructions;
mod paths;
pub mod service;

pub use configuration::{ConfigSelection, ConfigSnapshot, ConfigSource, load_config};
pub use files::{SourceError, SourceErrorKind, SourceResult};
pub use instructions::{InstructionLoader, InstructionStore, ProjectScope};
pub use paths::{Platform, UserDirectories};

/// 所有用户输入文件统一限制为 2 MiB；指令累计上限另计。
pub const FILE_LIMIT: usize = next_agent::Config::SOURCE_LIMIT;
