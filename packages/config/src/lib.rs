//! 以JSON Schema描述约束和文档，并提供限域配置能力的共享基础层。
//!
//! 本库不发现文件、不读取环境、不激活业务组件。host负责注册与限域能力，
//! app负责可信来源；所有Schema引用必须包含在声明内，编译不会访问网络或磁盘。
mod binding;
mod compilation;
pub use compilation::CompilationScope;
mod startup_compilation;
pub use startup_compilation::StartupCompilationScope;
mod document;
mod documentation;
/// Serde 与严格 JSON 的递归重复键边界。
pub mod strict;
pub use document::{DocumentError, ParsedDocument, Position};
/// 跨语言Reader/Binder协议和本地宿主适配端口。
pub mod protocol;

pub use binding::{ConfigBinding, ConfigRef, ConfigSnapshot};
mod error;
mod merge;
pub use merge::MergePolicy;
mod schema;

pub use error::{Error, ErrorKind, Result};
pub use schema::{CompiledDefinition, DRAFT, Definition};
pub use schemars::{self, JsonSchema};
