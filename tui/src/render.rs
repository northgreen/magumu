//! 内容准备与只读绘制的分界；缓存是派生画面，Desktop才是视口和布局权威
//!
//! 生产长内容经layout_jobs/scene_jobs计算池准备，paint只复制可见单元格。
//! 主题/焦点只改变paint键；迟到布局不得覆盖用户最新滚动或丢失旧阅读锚点
use crate::{framework::WindowId, state::Ui, workspace::BufferKind};
pub(crate) mod blocks;
mod completion;
pub(crate) mod content;
pub(crate) mod layout_jobs;
pub(crate) mod markdown;
pub(crate) mod scene_jobs;
pub(crate) mod wrapped;
use crate::scene::text::Line;
use ratatui::{
    Frame,
    layout::Rect,
    widgets::{Block, Borders, Clear, Paragraph},
};

/// 按内容版本和视口准备的终端单元格；输入重绘不重新遍历整段历史
pub(crate) struct DocumentFrame {
    key: (
        crate::framework::BufferId,
        u64,
        Rect,
        u16,
        u16,
        usize,
        u64,
        bool,
    ),
    cells: ratatui::buffer::Buffer,
}
fn prepare_document_frames(ui: &mut Ui, area: Rect) {
    let placements = ui.desktop.arrange(area);
    let visible = placements
        .iter()
        .map(|placement| placement.window)
        .collect::<std::collections::BTreeSet<_>>();
    ui.document_frames.retain(|id, _| visible.contains(id));
    let layout_keys = placements
        .iter()
        .filter_map(|placement| {
            let window = ui.desktop.window(placement.window)?;
            Some((
                window.buffer,
                placement
                    .area
                    .width
                    .saturating_sub(border(ui, window))
                    .max(1),
                window.viewport.selection,
            ))
        })
        .collect::<std::collections::BTreeSet<_>>();
    ui.wrap_cache
        .borrow_mut()
        .retain(|key, _| layout_keys.contains(key));
    ui.document_failures
        .retain(|key, _| layout_keys.contains(key));
    ui.block_layouts.borrow_mut().retain(|(buffer, width), _| {
        layout_keys
            .iter()
            .any(|(id, w, _)| id == buffer && w == width)
    });
    for placement in placements {
        let Some(window) = ui.desktop.window(placement.window) else {
            continue;
        };
        let Some(buffer) = ui.desktop.buffer(window.buffer) else {
            continue;
        };
        let content = &buffer.content;
        if content.scene.is_some()
            || content.pane.is_some()
            || content.kind == BufferKind::Candidates
        {
            continue;
        }
        let inner = if border(ui, window) > 0 {
            Block::default().borders(Borders::ALL).inner(placement.area)
        } else {
            placement.area
        };
        let view = &window.viewport;
        let key = (
            window.buffer,
            buffer.revision,
            inner,
            view.scroll,
            view.horizontal,
            view.selection,
            theme(ui).revision,
            ui.desktop.focused() == Some(placement.window),
        );
        if ui
            .document_frames
            .get(&placement.window)
            .is_some_and(|cache| cache.key == key)
        {
            continue;
        }
        let layouts = ui.wrap_cache.borrow();
        let Some(layout) = layouts.get(&(window.buffer, inner.width.max(1), view.selection)) else {
            continue;
        };
        let theme = theme(ui).with_focus(ui.desktop.focused() == Some(placement.window));
        let mut cells = layout.paint(inner, view.scroll as usize, view.horizontal, &theme);
        if let Some(previous) = ui.document_frames.get(&placement.window) {
            crate::scene::paint::preserve_wide_transitions(&previous.cells, &mut cells);
        }
        ui.document_frames
            .insert(placement.window, DocumentFrame { key, cells });
    }
}

/// 同步准备入口，供直接Ui使用者/测试；area单位为终端单元格
///
/// 生产DesktopSession采用异步计算池入口；本方法刷新内容与索引但不绘制终端
pub fn prepare(ui: &mut Ui, area: Rect) {
    begin_prepare(ui, area);
    refresh_buffers(ui);
    layout_jobs::prepare_sync(ui, area);
    finish_prepare(ui, area);
}
pub(crate) fn begin_prepare(ui: &mut Ui, area: Rect) {
    ui.reconcile_input();
    ui.last_area = area;
    ui.save_cursor();
    ui.sync_candidates();
}
pub(crate) fn finish_prepare(ui: &mut Ui, area: Rect) {
    ui.selected_tools
        .retain(|id, _| ui.desktop.window(*id).is_some());
    ui.scroll_bounds
        .retain(|id, _| ui.desktop.window(*id).is_some());
    for placement in ui.desktop.arrange(area) {
        if placement.area.width > 0 && placement.area.height > 0 {
            let viewport = prepared_viewport(ui, placement.window, placement.area);
            *ui.desktop.viewport_mut(placement.window).unwrap() = viewport;
            let window = ui.desktop.window(placement.window).unwrap();
            let buffer = window.buffer;
            let width = placement
                .area
                .width
                .saturating_sub(border(ui, window))
                .max(1);
            let page = window.viewport.selection;
            if ui.desktop.buffer(buffer).unwrap().content.pane.is_none() {
                let max = paragraph_scroll_limit(ui, placement.window, placement.area);
                ui.scroll_bounds
                    .insert(placement.window, (buffer, width, page, max));
            }
        }
    }
    let _ = ui.desktop.take_invalidated();
    prepare_document_frames(ui, area);
}
/// 只命中已展示且版本一致的布局；准备中的旧画面不能被解释成另一张新卡片
pub(crate) fn tool_at(
    ui: &Ui,
    id: WindowId,
    x: u16,
    y: u16,
) -> Option<crate::components::document::ToolRef> {
    let window = ui.desktop.window(id)?;
    let buffer = ui.desktop.buffer(window.buffer)?;
    let place = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|place| place.window == id)?;
    let inset = border(ui, window) / 2;
    if x < place.area.x + inset
        || y < place.area.y + inset
        || x >= place.area.right().saturating_sub(inset)
        || y >= place.area.bottom().saturating_sub(inset)
    {
        return None;
    }
    let width = place.area.width.saturating_sub(inset * 2).max(1);
    let wrapped = ui.wrap_cache.borrow();
    let wrapped = wrapped.get(&(window.buffer, width, window.viewport.selection))?;
    let layouts = ui.block_layouts.borrow();
    let layout = layouts.get(&(window.buffer, width))?;
    if !wrapped.current(buffer.revision) || !layout.current(buffer.revision) {
        return None;
    }
    layout.tool_at_line(
        wrapped.logical_line(window.viewport.scroll as usize + (y - place.area.y - inset) as usize),
    )
}
fn prepared_viewport(ui: &Ui, id: WindowId, area: Rect) -> crate::framework::Viewport {
    let window = ui.desktop.window(id).unwrap();
    let buffer = &ui.desktop.buffer(window.buffer).unwrap().content;
    let mut view = window.viewport.clone();
    let border = border(ui, window);
    if buffer.pane.is_some() {
        let mut editor = buffer.pane.as_ref().unwrap().editor.clone();
        editor.cursor = view.cursor.min(editor.text.len());
        while !editor.text.is_char_boundary(editor.cursor) {
            editor.cursor -= 1;
        }
        let (_, row) = editor.position(area.width.saturating_sub(border).max(1) as usize);
        if view.follow {
            view.scroll = row
                .saturating_sub(area.height.saturating_sub(border).max(1) as usize - 1)
                .min(u16::MAX as usize) as u16;
        }
        return view;
    }
    if (buffer.kind == BufferKind::Extension && !buffer.items.is_empty())
        || matches!(
            buffer.kind,
            BufferKind::Agents | BufferKind::Tasks | BufferKind::Palette
        )
    {
        view.selection = view.selection.min(buffer.items.len().saturating_sub(1));
        let width = area.width.saturating_sub(border).max(1);
        let height = usize::from(area.height.saturating_sub(border));
        let logical = buffer.items[..view.selection]
            .iter()
            .map(|item| item.text.split('\n').count())
            .sum();
        if let Some(layout) = ui
            .wrap_cache
            .borrow()
            .get(&(window.buffer, width, view.selection))
        {
            let start = layout.screen_line(logical);
            let end = layout.screen_line(
                logical
                    + buffer
                        .items
                        .get(view.selection)
                        .map_or(1, |item| item.text.split('\n').count()),
            );
            let scroll = usize::from(view.scroll);
            if start < scroll || end.saturating_sub(start) > height {
                view.scroll = start.min(u16::MAX as usize) as u16;
            } else if end > scroll.saturating_add(height) {
                view.scroll = end.saturating_sub(height).min(u16::MAX as usize) as u16;
            }
        }
        return view;
    }
    // Prepare与输入共用边界；跟随是窗口状态，不随共享Buffer复制给其他窗口
    let max = paragraph_scroll_limit(ui, id, area);
    if buffer.kind == BufferKind::Conversation && view.follow {
        view.scroll = max;
    } else {
        view.scroll = view.scroll.min(max);
        if buffer.kind == BufferKind::Conversation && view.scroll == max {
            view.follow = true;
        }
    }
    view
}

/// 输入与Prepare使用同一换行索引，避免输入后先绘制越界画面，再被Prepare拉回
pub(crate) fn scroll_limit(ui: &Ui, id: WindowId) -> Option<u16> {
    let window = ui.desktop.window(id)?;
    let buffer = &ui.desktop.buffer(window.buffer)?.content;
    if buffer.pane.is_some() {
        return None;
    }
    let area = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|placement| placement.window == id)?
        .area;
    let width = area.width.saturating_sub(border(ui, window)).max(1);
    // 读取最近已展示画面的边界；新内容在后台排版时，收键不能同步重算整段历史
    Some(
        ui.scroll_bounds
            .get(&id)
            .filter(|(buffer, w, page, _)| {
                *buffer == window.buffer && *w == width && *page == window.viewport.selection
            })
            .map_or(0, |(_, _, _, max)| *max),
    )
}

fn paragraph_scroll_limit(ui: &Ui, id: WindowId, area: Rect) -> u16 {
    let window = ui.desktop.window(id).unwrap();
    let view = &window.viewport;
    let border = border(ui, window);
    let width = area.width.saturating_sub(border).max(1);
    let count = ui
        .wrap_cache
        .borrow()
        .get(&(window.buffer, width, view.selection))
        .map_or(0, wrapped::WrappedLines::count);
    count
        .saturating_sub(area.height.saturating_sub(border) as usize)
        .min(u16::MAX as usize) as u16
}
/// 仅绘制已准备内容，不改变Desktop、候选、内容或光标状态
pub fn render(frame: &mut Frame, ui: &Ui) {
    let area = frame.area();
    frame.render_widget(Block::default().style(theme(ui).style("ui.surface")), area);
    if area.width < 48 || area.height < 12 {
        frame.render_widget(
            Paragraph::new(
                "next-agents\nTerminal too small — resize to at least 48 × 12\nCtrl+D to exit",
            )
            .style(theme(ui).style("ui.accent")),
            area,
        );
        return;
    }
    let placements = ui.desktop.arrange(area);
    let dim_before = placements.iter().rposition(|placement| {
        placement.floating
            && ui
                .desktop
                .window(placement.window)
                .is_some_and(|window| window.options.backdrop == crate::framework::Backdrop::Dim)
    });
    for (index, placement) in placements.into_iter().enumerate() {
        if placement.area.width == 0 || placement.area.height == 0 {
            continue;
        }
        if dim_before == Some(index) {
            dim_backdrop(frame.buffer_mut(), area, theme(ui).style("ui.backdrop"));
        }
        if placement.floating {
            frame.render_widget(Clear, placement.area);
        }
        render_window(frame, ui, placement.window, placement.area);
    }
}

/// 遮罩只修改本帧的下层单元格；仅执行一次，避免多浮窗反复累乘暗化。
/// 不触碰源文档、排版缓存或鼠标路由，关闭浮窗的下一帧自然恢复。
fn dim_backdrop(buffer: &mut ratatui::buffer::Buffer, area: Rect, style: ratatui::style::Style) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &mut buffer[(x, y)];
            cell.modifier.remove(ratatui::style::Modifier::BOLD);
            cell.set_style(style);
        }
    }
}
#[cfg(test)]
mod backdrop_tests {
    use super::*;
    #[test]
    fn shading_is_frame_local_and_keeps_glyphs_and_background() {
        use ratatui::{
            buffer::Buffer,
            style::{Color, Modifier, Style},
        };
        let area = Rect::new(0, 0, 4, 2);
        let mut frame = Buffer::empty(area);
        frame[(1, 0)].set_symbol("文").set_style(
            Style::default()
                .fg(Color::White)
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        );
        let source = frame.clone();
        dim_backdrop(&mut frame, area, Style::default().fg(Color::DarkGray));
        assert_eq!(frame[(1, 0)].symbol(), "文");
        assert_eq!(frame[(1, 0)].bg, Color::Blue);
        assert_eq!(frame[(1, 0)].fg, Color::DarkGray);
        assert!(!frame[(1, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(
            source[(1, 0)].fg,
            Color::White,
            "原内容与下一帧来源保持不变"
        );
    }
}
fn refresh_buffers(ui: &mut Ui) {
    let visible = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter(|p| p.area.width > 0 && p.area.height > 0)
        .filter_map(|p| ui.desktop.window(p.window).map(|w| w.buffer))
        .collect::<std::collections::BTreeSet<_>>();
    let plans = ui
        .desktop
        .buffers()
        .filter(|b| visible.contains(&b.id))
        .map(|b| (b.id, b.content.kind))
        .collect::<Vec<_>>();
    for (id, kind) in plans {
        if matches!(kind, BufferKind::Editor | BufferKind::Candidates) {
            continue;
        }
        if kind == BufferKind::Extension {
            continue;
        }
        let projection = project_buffer(ui, id);
        let buffer = ui.desktop.buffer_mut(id).unwrap();
        buffer.content.blocks = projection.blocks;
        buffer.content.lines = projection.lines;
        buffer.content.items = projection.items.into_iter().collect();
        buffer.content.pages = projection.pages;
        buffer.revision = ui.snapshot.sequence;
    }
}
pub(crate) fn project_buffer(ui: &Ui, id: crate::framework::BufferId) -> content::Projection {
    let buffer = &ui.desktop.buffer(id).unwrap().content;
    if matches!(
        buffer.kind,
        BufferKind::Conversation
            | BufferKind::Tools
            | BufferKind::Diff
            | BufferKind::Summary
            | BufferKind::Prompt
    ) {
        crate::scene::statistics::content();
    }
    if buffer.kind == BufferKind::Palette {
        let query = buffer.query.to_lowercase();
        let items = ui
            .commands
            .iter()
            .filter(|command| {
                format!("{} {}", command.name, command.description)
                    .to_lowercase()
                    .contains(&query)
            })
            .map(|command| {
                content::ContentItem::new(format!(
                    "{} {}\n{}",
                    command.name, command.usage, command.description
                ))
            })
            .collect();
        content::Projection {
            blocks: vec![],
            lines: styled_text(&format!("筛选：{query}")),
            items,
            pages: vec![],
        }
    } else {
        let mut projection = content::build(
            ui,
            buffer.kind,
            buffer.agent,
            &buffer.query,
            buffer.tool_reference.as_ref(),
        );
        let chrome = match buffer.kind {
            BufferKind::Header => Some("ui.accent"),
            BufferKind::Status => Some("ui.muted"),
            _ => None,
        };
        if let Some(group) = chrome {
            for line in &mut projection.lines {
                line.style = crate::scene::text::Style::group(group);
                for span in &mut line.spans {
                    span.style = crate::scene::text::Style::default();
                }
            }
        }
        projection
    }
}
fn render_window(frame: &mut Frame, ui: &Ui, id: WindowId, area: Rect) {
    let window = ui.desktop.window(id).unwrap().clone();
    let focused = ui.desktop.focused() == Some(id);
    let buffer = ui.desktop.buffer(window.buffer).unwrap();
    let kind = buffer.content.kind;
    let agent = buffer
        .content
        .agent
        .and_then(|id| ui.snapshot.agents.get(&id));
    let title = match kind {
        BufferKind::Conversation => format!(
            " CONVERSATION · agent {} · F5 tool details ",
            buffer.content.agent.unwrap_or(0)
        ),
        BufferKind::Editor => agent
            .map(|a| format!(" {} · {} · {} ", a.name, a.model, a.workspace.display()))
            .unwrap_or_else(|| " 输入 · /agent NAME ROLE ".into()),
        BufferKind::Agents => " AGENTS · Alt ↑↓ ".into(),
        BufferKind::Tasks => " TASKS · ↑↓选择 · a验收 p暂停 r恢复 x取消 ".into(),
        BufferKind::Inbox => " INBOX · y allow · n deny · /answer ID TEXT ".into(),
        BufferKind::Runtime => " RUNTIME / ROLE CONTRACTS ".into(),
        BufferKind::Palette => format!(
            " COMMAND PALETTE · {} · ↑↓选择 · Enter/Tab填入 · Esc关闭 ",
            buffer.content.query
        ),
        BufferKind::Tools => " TOOL DETAILS · Esc关闭 ".into(),
        BufferKind::Diff => " DIFF · Esc关闭 ".into(),
        BufferKind::Summary => " 上下文摘要 · Esc关闭 ".into(),
        BufferKind::Prompt => " 提示词与工具快照 · Esc关闭 ".into(),
        BufferKind::Buffers => " BUFFERS / WINDOWS · Esc关闭 ".into(),
        _ => buffer.title.clone(),
    };
    if kind == BufferKind::Candidates {
        completion::render_completion(frame, ui, area);
        return;
    }
    let title = if buffer.content.offline {
        format!("{title} · 内容提供者离线")
    } else {
        title
    };
    let title = if window.options.title {
        window.title.as_deref().unwrap_or(&title)
    } else {
        ""
    };
    let label = format!("{} W{} B{} ", title, id.0, window.buffer.0);
    let border = border(ui, &window);
    let block = if border > 0 {
        panel(ui, &label).border_style(theme(ui).style(if focused {
            "ui.border.focused"
        } else {
            "ui.border.unfocused"
        }))
    } else {
        Block::default().style(theme(ui).style("ui.surface"))
    };
    let margin = border / 2;
    if buffer.content.pane.is_some() {
        let mut editor = buffer.content.pane.as_ref().unwrap().editor.clone();
        editor.cursor = window.viewport.cursor.min(editor.text.len());
        while !editor.text.is_char_boundary(editor.cursor) {
            editor.cursor -= 1;
        }
        let width = area.width.saturating_sub(border).max(1) as usize;
        let (col, row) = editor.position(width);
        let inner = area.height.saturating_sub(border).max(1) as usize;
        let scroll = if window.viewport.follow {
            row.saturating_sub(inner - 1).min(u16::MAX as usize) as u16
        } else {
            window.viewport.scroll
        };
        let mut input = editor.wrapped_lines(width).join("\n");
        for (index, image) in buffer
            .content
            .pane
            .as_ref()
            .unwrap()
            .attachments
            .iter()
            .enumerate()
        {
            input.push_str(&format!(
                "  [附件{} {}×{} {} {}字节]",
                index + 1,
                image.width,
                image.height,
                image.mime,
                image.bytes
            ));
        }
        frame.render_widget(Paragraph::new(input).scroll((scroll, 0)).block(block), area);
        if focused
            && row >= scroll as usize
            && row < (scroll as usize + inner)
            && area.width > border
            && area.height > border
        {
            frame.set_cursor_position((
                area.x + margin + (col as u16).min(area.width.saturating_sub(border + 1)),
                area.y + margin + (row - scroll as usize) as u16,
            ));
        }
        return;
    }
    if buffer.content.scene.is_some() {
        frame.render_widget(block.clone(), area);
        scene_jobs::draw(frame, ui, id, block.inner(area));
        return;
    }
    let view = &window.viewport;
    if let Some(cache) = ui.document_frames.get(&id)
        && cache.key
            == (
                window.buffer,
                buffer.revision,
                block.inner(area),
                view.scroll,
                view.horizontal,
                view.selection,
                theme(ui).revision,
                focused,
            )
    {
        frame.render_widget(block, area);
        for y in cache.cells.area.y..cache.cells.area.bottom() {
            for x in cache.cells.area.x..cache.cells.area.right() {
                frame.buffer_mut()[(x, y)] = cache.cells[(x, y)].clone();
            }
        }
        return;
    }
    // 等待后台新内容时仍保留原单元格；绘制路径不能重新排版或复制全部历史
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if let Some(layout) =
        ui.wrap_cache
            .borrow()
            .get(&(window.buffer, inner.width.max(1), view.selection))
    {
        let theme = theme(ui).with_focus(focused);
        let mut cells = layout.paint(inner, view.scroll as usize, view.horizontal, &theme);
        if let Some(previous) = ui.document_frames.get(&id) {
            crate::scene::paint::preserve_wide_transitions(&previous.cells, &mut cells);
        }
        for y in inner.y..inner.bottom() {
            for x in inner.x..inner.right() {
                frame.buffer_mut()[(x, y)] = cells[(x, y)].clone();
            }
        }
        return;
    }
    if let Some(cache) = ui.document_frames.get(&id) {
        let visible = cache.cells.area.intersection(area);
        for y in visible.y..visible.bottom() {
            for x in visible.x..visible.right() {
                frame.buffer_mut()[(x, y)] = cache.cells[(x, y)].clone();
            }
        }
    }
}
pub(crate) fn border(ui: &Ui, window: &crate::framework::Window) -> u16 {
    let chrome = ui.desktop.buffer(window.buffer).is_some_and(|buffer| {
        matches!(buffer.content.kind, BufferKind::Header | BufferKind::Status)
    });
    if window.options.border && !chrome {
        2
    } else {
        0
    }
}
pub(crate) fn document_lines(
    content: &crate::workspace::AppBuffer,
    selection: usize,
) -> std::borrow::Cow<'_, [Line<'static>]> {
    if matches!(content.kind, BufferKind::Header | BufferKind::Status) {
        let mut lines = content.lines.clone();
        for line in &mut lines {
            line.overflow = crate::scene::Overflow::Clip;
        }
        return std::borrow::Cow::Owned(lines);
    }
    if !content.items.is_empty() {
        let mut lines = Vec::new();
        for (index, item) in content.items.iter().enumerate() {
            let style = if index == selection {
                item.style
                    .clone()
                    .patch(crate::scene::text::Style::group("ui.selected"))
            } else {
                item.style.clone()
            };
            for (row, text) in item.text.split('\n').enumerate() {
                let prefix = if row == 0 && index == selection {
                    "▸ "
                } else {
                    "  "
                };
                lines.push(Line::styled(format!("{prefix}{text}"), style.clone()));
            }
        }
        return std::borrow::Cow::Owned(lines);
    }
    if !content.pages.is_empty() {
        return std::borrow::Cow::Borrowed(&content.pages[selection.min(content.pages.len() - 1)]);
    }
    std::borrow::Cow::Borrowed(&content.lines)
}
pub(crate) fn theme(ui: &Ui) -> std::sync::Arc<crate::scene::highlight::ResolvedTheme> {
    if let Some(appearance) = &ui.appearance {
        return appearance.theme();
    }
    static DEFAULT: std::sync::OnceLock<std::sync::Arc<crate::scene::highlight::ResolvedTheme>> =
        std::sync::OnceLock::new();
    DEFAULT
        .get_or_init(|| {
            std::sync::Arc::new(
                crate::components::theme_provider::default_theme()
                    .compile(0)
                    .expect("默认主题"),
            )
        })
        .clone()
}
fn panel(ui: &Ui, title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(safe(title))
        .style(theme(ui).style("ui.surface"))
        .border_style(theme(ui).style("ui.muted"))
}
pub(crate) fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '�'
            } else {
                c
            }
        })
        .collect()
}
fn styled_text(text: &str) -> Vec<crate::scene::text::Line<'static>> {
    use crate::scene::text::{Line, Style};
    let mut code = false;
    text.lines()
        .map(|line| {
            let line = safe(line);
            let style = if line.starts_with("```") {
                code = !code;
                Style::group("ui.muted")
            } else if code {
                Style::group("syntax.plain")
            } else if line.starts_with('+') {
                Style::group("diff.add")
            } else if line.starts_with('-') {
                Style::group("diagnostic.error")
            } else if line.starts_with('#') {
                Style::group("markdown.heading")
            } else {
                Style::group("ui.text")
            };
            Line::styled(line, style)
        })
        .collect()
}
