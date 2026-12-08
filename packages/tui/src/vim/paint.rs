//! 仅 Visual 窗口构造带字素选区的硬折行；普通编辑绘制沿原路径。
use super::Mode;
use crate::{Editor, Ui, framework::WindowId};
use ratatui::{
    style::Style,
    text::{Line, Span, Text},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) fn selected(
    ui: &Ui,
    window: WindowId,
    editor: &Editor,
    width: usize,
    style: Style,
) -> Option<Text<'static>> {
    let view = ui.desktop.window(window)?;
    let state = ui.vim_views.get(&(window, view.buffer))?;
    if !matches!(state.mode, Mode::Visual | Mode::VisualLine) {
        return None;
    }
    if state.revision != ui.desktop.buffer(view.buffer)?.revision {
        return None;
    }
    let range = state.selection(editor);
    let mut rows = vec![Line::default()];
    let mut column = 0;
    for (byte, grapheme) in editor.text.grapheme_indices(true) {
        let chosen = range.contains(&byte);
        if grapheme == "\n" {
            if chosen {
                rows.last_mut()?.spans.push(Span::styled(" ", style));
            }
            rows.push(Line::default());
            column = 0;
            continue;
        }
        let visible = if grapheme == "\t" {
            "    "
        } else if grapheme.chars().any(char::is_control)
            || grapheme.width() > width
        {
            "�"
        } else {
            grapheme
        };
        for part in visible.graphemes(true) {
            if column + part.width() > width {
                rows.push(Line::default());
                column = 0;
            }
            rows.last_mut()?.spans.push(Span::styled(
                part.to_owned(),
                if chosen { style } else { Style::default() },
            ));
            column += part.width();
        }
    }
    if column == width {
        rows.push(Line::default());
    }
    Some(Text::from(rows))
}
/// 截断外部光标到前一个完整字素，复用渲染与策略的坐标边界。
pub(crate) fn boundary(text: &str, cursor: usize) -> usize {
    if cursor >= text.len() {
        return text.len();
    }
    text.grapheme_indices(true)
        .map(|p| p.0)
        .take_while(|at| *at <= cursor)
        .last()
        .unwrap_or(0)
}
