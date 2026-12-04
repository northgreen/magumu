//! 工具领域错误；业务身份和审批审计由外围错误投影保留。
use crate::{lsp::Failure, workspace::FileFailure};
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 失败包含稳定分类，调用方按变体处理取消及部分副作用。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[serde(tag = "kind", content = "detail")]
#[component_value(name = "tools.failure", version = 1)]
pub enum Error {
    /// 声明或装配错误。
    Configuration(String),
    /// 受管调用错误。
    Protocol(String),
    /// 系统IO错误。
    Io(String),
    /// 参数违反Schema或工具边界。
    InvalidArguments(String),
    /// 输出违反Schema或格式。
    InvalidOutput(String),
    /// 工具缺失、代次撤销或替换。
    ToolUnavailable(String),
    /// 外围权限能力拒绝。
    PermissionDenied(String),
    /// 已观察取消并完成回收。
    Cancelled,
    /// 写入可能已经发生，须读取现状后决定下一步。
    PartialEffects(String),
    /// 文件访问错误。
    FileAccess {
        /// 展示路径。
        path: String,
        /// 稳定分类。
        reason: FileFailure,
    },
    /// 精确补丁基准冲突。
    Conflict {
        /// 预期内容摘要。
        expected: u64,
        /// 当前内容摘要。
        actual: u64,
    },
    /// 分页数据源发生变化。
    SourceChanged {
        /// 游标绑定版本。
        expected: String,
        /// 当前版本。
        actual: String,
    },
    /// 子进程失败，输出有界。
    CommandFailed {
        /// 可用退出码。
        code: Option<i32>,
        /// 标准输出。
        stdout: String,
        /// 标准错误。
        stderr: String,
        /// 是否截断。
        truncated: bool,
    },
    /// LSP错误分类。
    Lsp(Failure),
    /// 语言后端的有界执行错误。
    Language {
        /// 产生失败的语言执行后端标识。
        backend: String,
        /// 后端返回的有界错误说明。
        message: String,
    },
}
/// 工具领域结果。
pub type Result<T> = std::result::Result<T, Error>;
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}
impl From<composition_compat::Error> for Error {
    fn from(error: composition_compat::Error) -> Self {
        Self::Protocol(error.to_string())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for Error {}
