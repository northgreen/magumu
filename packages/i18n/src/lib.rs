//! 界面语言的不可变资源快照；模型提示词、业务数据和原始错误保持独立。
//!
//! Fluent负责语序、变量、选择与复数。资源在注册时解析，绘制只查询已编译
//! 快照。命名空间是组件声明的归属边界，外部组件的注册权限由宿主检查。

mod catalog;
mod settings;
mod types;

pub use catalog::{Catalog, CatalogBuilder};
pub use settings::{ResourceFile, Settings};
pub use types::{Argument, Arguments, Error, Formatted, Locale, Message};

#[cfg(test)]
mod tests;
