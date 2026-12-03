//! LSP稳定错误；服务器运行实现由runtime显式装配。
mod settings;
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};
pub use settings::{Server, Settings};

/// 协议边缘稳定错误分类。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.lsp_failure", version = 1)]
pub enum Failure {
    /// 进程启动失败。
    Spawn,
    /// 响应结构或协议无效。
    Protocol,
    /// 服务器异常退出。
    Crashed,
    /// 关闭握手失败。
    Shutdown,
    /// 调用取消。
    Cancelled,
    /// 请求超时。
    Timeout,
    /// 服务器退役。
    Retired,
    /// 远端错误。
    Remote,
    /// 能力或方法缺失。
    Unsupported,
    /// 文本或路径编码错误。
    Encoding,
    /// URI错误。
    Uri,
    /// 文档或版本错误。
    Document,
    /// 资源超限。
    Limit,
    /// 文档版本过期。
    Stale,
}
