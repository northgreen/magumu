//! Markdown 与工具展示器共用同一着色实现及进程缓存
use crate::{
    components::document::{DocumentLine, LineExt},
    scene::text::Line,
};
#[cfg(test)]
pub(super) use magumu_tool_presenter::highlight_configuration as configuration;
fn native(lines: Vec<DocumentLine>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|line| line.native().expect("共享着色器只生成有效语义组"))
        .collect()
}
pub(super) fn code(source: &str, name: &str) -> Vec<Line<'static>> {
    native(magumu_tool_presenter::highlight_code(source, name))
}
pub(super) fn stream(source: &str, name: &str) -> Vec<Line<'static>> {
    native(magumu_tool_presenter::highlight_stream(source, name))
}
