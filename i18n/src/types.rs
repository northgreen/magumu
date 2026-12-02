//! 跨语言数据只携带消息身份与拥有型参数，不传Fluent内部对象。
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 首发界面语言；配置省略时使用中文，与模型的输出语言无关。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    ComponentValue,
)]
#[component_value(name = "ui.locale.language", version = 1)]
pub enum Locale {
    /// 简体中文，所有消息的基线资源。
    #[default]
    #[serde(rename = "zh-CN")]
    Chinese,
    /// 英语；缺少对应消息时明确回退中文。
    #[serde(rename = "en-US")]
    English,
}

impl Locale {
    /// 返回资源和配置共用的BCP-47语言标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chinese => "zh-CN",
            Self::English => "en-US",
        }
    }
}

/// Fluent的受限参数值；身份和精确大整数应以文字传入。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
#[component_value(name = "ui.locale.argument", version = 1)]
pub enum Argument {
    /// 原样代入的文字；最终终端控制字符仍由显示协议处理。
    Text(String),
    /// 用于复数和数字格式的有限数字，不用于64位身份比较。
    Number(f64),
}

/// 一条消息的命名参数，顺序稳定且拒绝跨ABI重复键。
pub type Arguments = BTreeMap<String, Argument>;

/// 稳定消息引用；ID、参数与最终语言分开保存。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ComponentValue)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.locale.message", version = 1)]
pub struct Message {
    /// 声明消息的组件命名空间。
    pub namespace: String,
    /// Fluent消息ID；不会用整段显示文案反查业务行为。
    pub id: String,
    /// 模板引用的参数，缺少参数会返回明确格式错误。
    pub arguments: Arguments,
}

/// 一次解析的文字与来源；回退可供检视，不伪装成完整译文。
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.locale.formatted", version = 1)]
pub struct Formatted {
    /// 已完成语序与复数选择的显示文本。
    pub text: String,
    /// 实际使用的资源语言。
    pub language: Locale,
    /// 请求语言缺少消息而改用中文资源时为true。
    pub fallback: bool,
    /// 产生结果的目录修订；格式化本身不会推进它。
    pub revision: u64,
}

/// 资源与格式化错误；只包含身份与约束，不复制用户参数正文。
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue,
)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
#[component_value(name = "ui.locale.error", version = 1)]
pub enum Error {
    /// 控制面等待期间语言或资源改变，旧修订不能覆盖新选择。
    RevisionConflict {
        /// 调用方读到的修订。
        expected: u64,
        /// 当前已提交的修订。
        actual: u64,
    },
    /// 命名空间或消息ID格式错误。
    InvalidIdentity(String),
    /// Fluent源码语法错误；注册候选不能替换现有资源。
    InvalidResource(String),
    /// 同一资源层重复声明消息。
    DuplicateMessage(String),
    /// 没有中文基线，无法执行可靠回退。
    MissingBaseline(String),
    /// 请求语言与中文基线都缺少该消息。
    MissingMessage(String),
    /// 参数缺失、类型无效或Fluent引用无法解析。
    Format(String),
    /// 资源、参数、输出或目录修订达到明确限额。
    Limit(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{self:?}")
    }
}

impl std::error::Error for Error {}
