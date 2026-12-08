//! 最小宿主的纯文本语义投影；语法引擎由外置组件负责。
use crate::{
    safe,
    text::{Line, Style},
};
use std::cell::RefCell;

#[derive(Default)]
pub(crate) struct Engine;
pub(super) fn code(source: &str, _: &str) -> Vec<Line<'static>> {
    source
        .lines()
        .map(|line| Line::styled(safe(line), Style::group("syntax.plain")))
        .collect()
}
pub(super) fn stream(source: &str, name: &str) -> Vec<Line<'static>> {
    code(source, name)
}
pub(crate) fn code_with(
    _: &RefCell<Engine>,
    source: &str,
    name: &str,
) -> Vec<Line<'static>> {
    code(source, name)
}
