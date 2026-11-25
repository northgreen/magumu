//! 以JSON Schema同时描述配置约束和文档的纯数据基础层。
//!
//! 本库不发现文件、不读取环境、不激活业务组件。host负责注册与限域能力，
//! app负责可信来源；所有Schema引用必须包含在声明内，编译不会访问网络或磁盘。
mod documentation;
mod error;
mod schema;

pub use error::{Error, ErrorKind, Result};
pub use schema::{CompiledDefinition, DRAFT, Definition};
pub use schemars::{self, JsonSchema};
