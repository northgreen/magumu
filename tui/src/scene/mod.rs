//! 保留式显示数据。节点只保存语义和几何，不含颜色、终端对象或窗口视口
//!
//! 这里的纯状态机不授予组件权限；宿主Surface服务须先核对调用者的原激活代次。
//! 更新成功才发布新revision，布局器可用dirty集合失效必要祖先而保留其他子树。
pub(crate) mod flow;
pub mod highlight;
pub mod layout;
pub mod paint;
mod tree;
pub use flow::{Fragment, TextRow};
use magumu_orchestration::Error;
pub use tree::*;
fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidOutput(message.into())
}
#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod tests;
/// 高亮名是语义名称，不是颜色或权限。保留点分命名空间，不接受控制字符
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'@')
                })
        })
}
pub mod statistics;
pub mod text;
mod word_wrap;
