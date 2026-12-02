//! 配置Schema与文档共用类型，资源文件路径由应用来源层规范化。
use crate::Locale;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 界面语言和明确选择的本地资源；修改只影响界面表达。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// 界面语言；省略使用zh-CN，不更改角色、提示词或模型参数。
    #[serde(default)]
    pub language: Locale,
    /// 用户明确指定的覆盖层；按声明顺序应用，不隐式加载项目文件。
    #[serde(default)]
    #[schemars(length(max = 32))]
    pub resources: Vec<ResourceFile>,
}

/// 一个可信配置来源授予的Fluent资源文件。
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceFile {
    /// 被覆盖的组件命名空间；如ui，禁止用文件内容推断归属。
    #[schemars(length(min = 1, max = 128))]
    #[schemars(regex(
        pattern = "^[A-Za-z][A-Za-z0-9_-]*(\\.[A-Za-z][A-Za-z0-9_-]*)*$"
    ))]
    pub namespace: String,
    /// 本文件包含的语言，与文件名分开声明。
    pub language: Locale,
    /// 本地UTF-8的.ftl路径；相对于声明此字段的配置文件解析。
    #[schemars(with = "String", length(min = 1, max = 4096))]
    pub path: PathBuf,
}
