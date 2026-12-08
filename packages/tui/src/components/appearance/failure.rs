//! 业务错误作为结构化结果穿过组件桥接，不能让revision冲突退化成Script字符串
use composition_compat::Error;

#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.failure", version = 1)]
/// 可跨组件区分的主题业务失败；不把并发冲突折叠为自由文本
pub enum ThemeFailure {
    /// 编译期间有效主题已被另一调用替换
    RevisionConflict {
        /// 本次候选起点版本
        expected: u64,
        /// 提交时实际有效版本
        actual: u64,
    },
    /// 名称既非provider也非固定内置flavor
    UnknownTheme {
        /// 被拒绝的名称
        name: String,
    },
    /// 候选定义或编译无效
    InvalidTheme {
        /// 具体校验原因
        message: String,
    },
    /// 读取/刷新来源失败
    Provider {
        /// 具体来源错误
        message: String,
    },
}
impl From<Error> for ThemeFailure {
    fn from(error: Error) -> Self {
        match error {
            Error::RevisionConflict { expected, actual } => {
                Self::RevisionConflict { expected, actual }
            }
            error => Self::InvalidTheme {
                message: error.to_string(),
            },
        }
    }
}
impl std::fmt::Display for ThemeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RevisionConflict { expected, actual } => {
                write!(
                    f,
                    "主题revision冲突：expected {expected}, actual {actual}"
                )
            }
            Self::UnknownTheme { name } => write!(f, "未知主题：{name}"),
            Self::InvalidTheme { message } => write!(f, "主题无效：{message}"),
            Self::Provider { message } => {
                write!(f, "主题提供者失败：{message}")
            }
        }
    }
}
