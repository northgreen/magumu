//! 输出选区的源坐标、只读移动和复制；不改变Buffer正文或编辑器。
use crate::{
    Ui,
    framework::{OutputMode, SourcePoint, WindowId},
};
use magumu_orchestration::{Error, Result};
use std::hash::{Hash, Hasher};
use unicode_segmentation::UnicodeSegmentation;
mod clipboard;
mod paint;
mod source;
use source::source_text;
#[cfg(test)]
mod tests;
pub(crate) use clipboard::copy;
pub(crate) use paint::paint;

pub(crate) fn with_layout<T>(
    ui: &Ui,
    window: WindowId,
    action: impl FnOnce(
        &crate::render::wrapped::WrappedLines,
        ratatui::layout::Rect,
    ) -> T,
) -> Option<T> {
    let view = ui.desktop.window(window)?;
    let area = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|place| place.window == window)?
        .area;
    let area = view.content_rect(area);
    let layouts = ui.wrap_cache.borrow();
    let layout = layouts.get(&(
        view.buffer,
        area.width.max(1),
        view.viewport.selection,
    ))?;
    if !layout.current(ui.desktop.buffer(view.buffer)?.revision) {
        return None;
    }
    Some(action(layout, area))
}
fn owner(ui: &Ui, window: WindowId) -> Option<u64> {
    let view = ui.desktop.window(window)?;
    let id = ui.desktop.buffer(view.buffer)?.content.provider?;
    Some(digest(&id))
}
fn digest(value: &impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// 源坐标独立于宽度。resize的新画面准备期间，复制仍可读取同修订旧布局的源。
/// 只接受当前Buffer修订与当前页，禁止用旧内容缓存补偿真正的来源变更。
fn with_source<T>(
    ui: &Ui,
    window: WindowId,
    index: usize,
    action: impl FnOnce(&crate::scene::text::Line<'static>, u64) -> T,
) -> Option<T> {
    let view = ui.desktop.window(window)?;
    let buffer = ui.desktop.buffer(view.buffer)?;
    if !buffer.content.blocks.is_empty() {
        let layouts = ui.block_layouts.borrow();
        let (_, layout) = layouts.iter().find(|((id, _), layout)| {
            *id == view.buffer && layout.current(buffer.revision)
        })?;
        return Some(action(
            layout.source(index)?,
            layout.source_prefix(index),
        ));
    }
    let layouts = ui.wrap_cache.borrow();
    let (_, layout) = layouts.iter().find(|((id, _, page), layout)| {
        *id == view.buffer
            && *page == view.viewport.selection
            && layout.current(buffer.revision)
    })?;
    Some(action(
        layout.source_line(index)?,
        layout.source_prefix(index),
    ))
}

fn text(ui: &Ui, window: WindowId, line: usize) -> Option<String> {
    with_source(ui, window, line, |source, _| {
        let text = source.to_string();
        let range = source.copy_range.clone().unwrap_or(0..text.len());
        text.get(range).map(str::to_owned)
    })?
}
fn guard(ui: &Ui, window: WindowId, point: SourcePoint) -> Option<u64> {
    let text = text(ui, window, point.line)?;
    let end = next(&text, point.byte);
    let prefix = with_source(ui, window, point.line, |_, prefix| prefix)?;
    Some(digest(&(prefix, text.get(..end)?)))
}
fn next(text: &str, byte: usize) -> usize {
    text.get(byte..)
        .and_then(|tail| tail.graphemes(true).next())
        .map_or(byte, |g| byte + g.len())
}
/// 来源被删除、重绑、换页或退役后立即拒绝使用旧选区。
pub(crate) fn valid(ui: &Ui, window: WindowId) -> bool {
    let Some(view) = ui.desktop.window(window) else {
        return false;
    };
    let selection = &view.output_selection;
    if selection.mode == OutputMode::Browse {
        return false;
    }
    let Some(buffer) = ui.desktop.buffer(view.buffer) else {
        return false;
    };
    selection.buffer == Some(view.buffer)
        && selection.owner == owner(ui, window)
        && selection.page == view.viewport.selection
        && !buffer.content.offline
        && selection.revision == buffer.revision
}
fn begin(
    ui: &mut Ui,
    window: WindowId,
    point: SourcePoint,
    mode: OutputMode,
) -> Result<()> {
    let view = ui.desktop.window(window).unwrap();
    let buffer = ui.desktop.buffer(view.buffer).unwrap();
    if buffer.content.pane.is_some() || buffer.content.offline {
        return Err(Error::InvalidTransition(
            "当前窗口没有可选择的只读正文".into(),
        ));
    }
    let expected = guard(ui, window, point).ok_or_else(missing)?;
    let selected = crate::framework::OutputSelection {
        mode,
        anchor: point,
        head: point,
        guards: [expected; 2],
        owner: owner(ui, window),
        buffer: Some(view.buffer),
        page: view.viewport.selection,
        revision: buffer.revision,
        dragging: false,
    };
    *ui.desktop.output_selection_mut(window).unwrap() = selected;
    ui.desktop.viewport_mut(window).unwrap().follow = false;
    ui.message =
        "输出Visual · hjkl/方向键扩展 · y复制阅读文本 · Y复制源码 · Esc退出"
            .into();
    Ok(())
}
fn missing() -> Error {
    Error::InvalidTransition("选区来源已改变或正文尚未准备".into())
}
/// 只在准备阶段重新核对变化来源；稳定重绘只比较修订与owner。
pub(crate) fn reconcile(ui: &mut Ui) {
    let windows = ui
        .desktop
        .windows()
        .filter(|view| view.output_selection.mode != OutputMode::Browse)
        .map(|view| view.id)
        .collect::<Vec<_>>();
    for window in windows {
        let view = ui.desktop.window(window).unwrap();
        let selection = view.output_selection.clone();
        let buffer = ui.desktop.buffer(view.buffer).unwrap();
        let revision = buffer.revision;
        let identity = selection.buffer == Some(view.buffer)
            && selection.owner == owner(ui, window)
            && selection.page == view.viewport.selection
            && !buffer.content.offline;
        if !identity {
            ui.desktop.output_selection_mut(window).unwrap().clear();
            continue;
        }
        if selection.revision == revision {
            continue;
        }
        let first = guard(ui, window, selection.anchor);
        let last = guard(ui, window, selection.head);
        // 异步排版尚未提交时保留源锚点，当前旧帧隐藏选区。
        if first.is_none() || last.is_none() {
            if with_layout(ui, window, |_, _| ()).is_some() {
                ui.desktop.output_selection_mut(window).unwrap().clear();
            }
            continue;
        }
        if first == Some(selection.guards[0])
            && last == Some(selection.guards[1])
        {
            ui.desktop.output_selection_mut(window).unwrap().revision =
                revision;
        } else {
            ui.desktop.output_selection_mut(window).unwrap().clear();
        }
    }
}
fn extend(ui: &mut Ui, window: WindowId, point: SourcePoint) -> Result<()> {
    if !valid(ui, window) {
        ui.desktop.output_selection_mut(window).unwrap().clear();
        return Err(missing());
    }
    let expected = guard(ui, window, point).ok_or_else(missing)?;
    let selected = ui.desktop.output_selection_mut(window).unwrap();
    selected.head = point;
    selected.guards[1] = expected;
    Ok(())
}
/// 语义Action入口；物理键只由Keymap解释。
pub(crate) fn execute(ui: &mut Ui, action: &str) -> Result<()> {
    let window = ui.desktop.focused().ok_or_else(missing)?;
    if action == "output.clear" {
        ui.desktop.output_selection_mut(window).unwrap().clear();
        ui.message = "已退出输出选择".into();
        return Ok(());
    }
    if matches!(action, "output.visual" | "output.lines") {
        let scroll = ui.desktop.window(window).unwrap().viewport.scroll;
        let point = with_layout(ui, window, |layout, area| {
            (scroll as usize..scroll as usize + area.height as usize)
                .find_map(|row| layout.source_hit(row, 0))
        })
        .flatten()
        .ok_or_else(missing)?;
        let mode = if action == "output.lines" {
            OutputMode::VisualLine
        } else {
            OutputMode::Visual
        };
        return begin(ui, window, point, mode);
    }
    if !valid(ui, window) {
        return Err(missing());
    }
    let mut point = ui.desktop.window(window).unwrap().output_selection.head;
    let line = text(ui, window, point.line).ok_or_else(missing)?;
    match action {
        "output.left" => {
            if point.byte > 0 {
                point.byte = line[..point.byte]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
            } else if point.line > 0 {
                point.line -= 1;
                let previous =
                    text(ui, window, point.line).ok_or_else(missing)?;
                point.byte = previous
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i);
            }
        }
        "output.right" => {
            let byte = next(&line, point.byte);
            if byte < line.len() {
                point.byte = byte;
            } else if text(ui, window, point.line + 1).is_some() {
                point.line += 1;
                point.byte = 0;
            }
        }
        "output.up" => {
            point.line = point.line.saturating_sub(1);
            point.byte = 0;
        }
        "output.down" => {
            if text(ui, window, point.line + 1).is_some() {
                point.line += 1;
            }
            point.byte = 0;
        }
        "output.home" => point.byte = 0,
        "output.end" => {
            point.byte = line
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i)
        }
        _ => return Err(Error::Unknown(action.into())),
    }
    extend(ui, window, point)?;
    let row = with_layout(ui, window, |layout, _| {
        layout.source_screen_line(point.line)
    })
    .unwrap_or(0);
    let height =
        with_layout(ui, window, |_, area| area.height as usize).unwrap_or(1);
    let viewport = ui.desktop.viewport_mut(window).unwrap();
    if row < viewport.scroll as usize {
        viewport.scroll = row as u16;
    }
    if row >= viewport.scroll as usize + height {
        viewport.scroll = row.saturating_sub(height.saturating_sub(1)) as u16;
    }
    Ok(())
}
/// 鼠标选择只接管只读Document；组件点击和编辑窗口沿原路径。
pub(crate) fn mouse(ui: &mut Ui, event: crossterm::event::MouseEvent) -> bool {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
    if event.modifiers.contains(KeyModifiers::SHIFT) {
        return false;
    }
    let pending = ui
        .desktop
        .windows()
        .filter(|view| view.output_selection.dragging)
        .map(|view| view.id)
        .collect::<Vec<_>>();
    let hit = ui.desktop.hit_test(ui.last_area, event.column, event.row);
    if matches!(event.kind, MouseEventKind::Down(MouseButton::Left)) {
        for window in &pending {
            ui.desktop.output_selection_mut(*window).unwrap().dragging = false;
        }
    } else if matches!(
        event.kind,
        MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left)
    ) && pending.first().is_some_and(|window| Some(*window) != hit)
    {
        if matches!(event.kind, MouseEventKind::Up(MouseButton::Left)) {
            for window in pending {
                ui.desktop.output_selection_mut(window).unwrap().dragging =
                    false;
            }
        }
        return true;
    }
    let Some(window) =
        ui.desktop.hit_test(ui.last_area, event.column, event.row)
    else {
        return false;
    };
    let view = ui.desktop.window(window).unwrap();
    let content = &ui.desktop.buffer(view.buffer).unwrap().content;
    if content.pane.is_some() || content.scene.is_some() {
        return false;
    }
    let dragging = view.output_selection.dragging;
    let scroll = view.viewport.scroll;
    let horizontal = view.viewport.horizontal;
    let point = with_layout(ui, window, |layout, area| {
        area.contains((event.column, event.row).into())
            .then(|| {
                layout.source_hit(
                    scroll as usize + (event.row - area.y) as usize,
                    event.column - area.x + horizontal,
                )
            })
            .flatten()
    })
    .flatten();
    let Some(point) = point else {
        if matches!(event.kind, MouseEventKind::Up(MouseButton::Left))
            && dragging
        {
            ui.desktop.output_selection_mut(window).unwrap().dragging = false;
            return true;
        }
        return false;
    };
    let result = match event.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            // 普通点击仍选择原工具记录；文本选区不能截断F5详情身份。
            let result = ui.click(event.column, event.row).map(|()| {
                let tool_message = ui
                    .selected_tools
                    .contains_key(&window)
                    .then(|| ui.message.clone());
                let selection =
                    ui.desktop.output_selection_mut(window).unwrap();
                selection.clear();
                selection.anchor = point;
                selection.head = point;
                if let Some(message) = tool_message {
                    ui.message = message;
                }
            });
            ui.desktop.output_selection_mut(window).unwrap().dragging = true;
            result
        }
        MouseEventKind::Drag(MouseButton::Left) if dragging => {
            let selection =
                &ui.desktop.window(window).unwrap().output_selection;
            let anchor = selection.anchor;
            if selection.mode == OutputMode::Browse {
                if point == anchor {
                    return true;
                }
                if let Err(error) =
                    begin(ui, window, anchor, OutputMode::Visual)
                {
                    ui.message = error.to_string();
                    return true;
                }
                ui.desktop.output_selection_mut(window).unwrap().dragging =
                    true;
            }
            extend(ui, window, point)
        }
        MouseEventKind::Up(MouseButton::Left) if dragging => {
            ui.desktop.output_selection_mut(window).unwrap().dragging = false;
            if ui.desktop.window(window).unwrap().output_selection.mode
                == OutputMode::Browse
            {
                Ok(())
            } else {
                extend(ui, window, point)
            }
        }
        _ => return false,
    };
    if let Err(error) = result {
        ui.message = error.to_string();
    }
    true
}
/// 显式复制时才收集选中源字节；物理折行不会引入换行。
pub(crate) fn selected_text(ui: &Ui, window: WindowId) -> Result<String> {
    if !valid(ui, window) {
        return Err(missing());
    }
    let selection = &ui.desktop.window(window).unwrap().output_selection;
    let (start, end) = selection.ordered();
    let mut result = String::new();
    for index in start.line..=end.line {
        let line = text(ui, window, index).ok_or_else(missing)?;
        let first =
            if index == start.line && selection.mode == OutputMode::Visual {
                start.byte
            } else {
                0
            };
        let last = if index == end.line && selection.mode == OutputMode::Visual
        {
            next(&line, end.byte)
        } else {
            line.len()
        };
        if index > start.line {
            result.push('\n');
        }
        result.push_str(line.get(first..last).ok_or_else(missing)?);
        if result.len() > crate::components::clipboard::MAX_TEXT_BYTES {
            return Err(Error::InvalidOutput("选区超过1MiB复制预算".into()));
        }
    }
    if selection.mode == OutputMode::VisualLine {
        result.push('\n');
    }
    Ok(result)
}
