//! 显式源码复制使用解析器绑定的原Markdown范围；普通文本沿阅读字节。
use super::*;
use crate::scene::text::RawSource;
use std::sync::Arc;

fn raw(ui: &Ui, window: WindowId, index: usize) -> Option<RawSource> {
    let view = ui.desktop.window(window)?;
    with_layout(ui, window, |layout, area| {
        let blocks = ui.block_layouts.borrow();
        let line = if ui.desktop.buffer(view.buffer)?.content.blocks.is_empty() {
            layout.source_line(index)?
        } else {
            blocks
                .get(&(view.buffer, area.width.max(1)))?
                .source(index)?
        };
        line.raw_source.clone()
    })?
}
pub(super) fn source_text(ui: &Ui, window: WindowId) -> Result<String> {
    if !valid(ui, window) {
        return Err(missing());
    }
    let selection = &ui.desktop.window(window).unwrap().output_selection;
    let (start, end) = selection.ordered();
    let mut result = String::new();
    let mut pending: Option<RawSource> = None;
    for index in start.line..=end.line {
        if let Some(raw) = raw(ui, window, index) {
            if let Some(previous) = &mut pending {
                if Arc::ptr_eq(&previous.text, &raw.text) {
                    previous.range.start = previous.range.start.min(raw.range.start);
                    previous.range.end = previous.range.end.max(raw.range.end);
                    continue;
                }
            }
            flush(&mut result, pending.take());
            pending = Some(raw);
        } else {
            flush(&mut result, pending.take());
            let line = text(ui, window, index).ok_or_else(missing)?;
            let first = if index == start.line && selection.mode == OutputMode::Visual {
                start.byte
            } else {
                0
            };
            let last = if index == end.line && selection.mode == OutputMode::Visual {
                next(&line, end.byte)
            } else {
                line.len()
            };
            append(&mut result, line.get(first..last).ok_or_else(missing)?);
        }
        if result.len() > crate::components::clipboard::MAX_TEXT_BYTES {
            return Err(Error::InvalidOutput("源码选区超过1MiB复制预算".into()));
        }
    }
    flush(&mut result, pending);
    if selection.mode == OutputMode::VisualLine {
        result.push('\n');
    }
    if result.len() > crate::components::clipboard::MAX_TEXT_BYTES {
        return Err(Error::InvalidOutput("源码选区超过1MiB复制预算".into()));
    }
    Ok(result)
}
fn flush(result: &mut String, source: Option<RawSource>) {
    if let Some(source) = source {
        append(result, &source.text[source.range]);
    }
}
fn append(result: &mut String, text: &str) {
    if !result.is_empty() {
        result.push('\n');
    }
    result.push_str(text);
}
