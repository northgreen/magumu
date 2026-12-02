//! 本地快路径使用与动态展示器完全相同的只读投影
use super::*;
use crate::components::document::{DocumentBlock, LineExt};
pub(super) fn project(
    source: &ToolExecution,
    detail: bool,
) -> Vec<NativeBlock> {
    let mode = if detail { Mode::Detail } else { Mode::Compact };
    let document = magumu_tool_presenter::project_document(source, mode);
    // 内置历史仍走原生预算路径，不把整个历史限成一个 RPC 载荷
    let Some(DocumentBlock::Text { lines }) =
        document.blocks.into_iter().next()
    else {
        unreachable!("共享默认展示器只构造一个文本块")
    };
    vec![NativeBlock {
        lines: lines
            .into_iter()
            .map(|line| line.native().expect("内置展示器只生成有效语义样式"))
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    }]
}
#[cfg(test)]
mod tests;
