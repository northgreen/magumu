//! 业务错误作为结构化结果穿过组件桥接，不能让revision冲突退化成Script字符串
use composition_compat::Error;

#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.failure", version = 1)]
pub enum ThemeFailure {
    RevisionConflict { expected: u64, actual: u64 },
    UnknownTheme { name: String },
    InvalidTheme { message: String },
    Provider { message: String },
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
                write!(f, "主题revision冲突：expected {expected}, actual {actual}")
            }
            Self::UnknownTheme { name } => write!(f, "未知主题：{name}"),
            Self::InvalidTheme { message } => write!(f, "主题无效：{message}"),
            Self::Provider { message } => write!(f, "主题提供者失败：{message}"),
        }
    }
}
