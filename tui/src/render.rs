use crate::{framework::WindowId, state::Ui, workspace::BufferKind};
pub(crate) mod blocks;
mod completion;
pub(crate) mod content;
pub(crate) mod layout_jobs;
pub(crate) mod markdown;
pub(crate) mod scene_jobs;
pub(crate) mod wrapped;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
const INK: Color = Color::Rgb(218, 223, 216);
const MUTED: Color = Color::Rgb(132, 149, 145);
const ACCENT: Color = Color::Rgb(118, 215, 180);
const BG: Color = Color::Rgb(17, 25, 28);

/// 按内容版本和视口准备的终端单元格；输入重绘不重新遍历整段历史
pub(crate) struct ParagraphCache {
    key: (crate::framework::BufferId, u64, Rect, u16, u16, usize),
    cells: ratatui::buffer::Buffer,
}
fn prepare_paragraphs(ui: &mut Ui, area: Rect) {
    use ratatui::widgets::Widget;
    let placements = ui.desktop.arrange(area);
    let visible = placements
        .iter()
        .map(|placement| placement.window)
        .collect::<std::collections::BTreeSet<_>>();
    ui.paragraphs.retain(|id, _| visible.contains(id));
    let layout_keys = placements
        .iter()
        .filter_map(|placement| {
            let window = ui.desktop.window(placement.window)?;
            Some((
                window.buffer,
                placement
                    .area
                    .width
                    .saturating_sub(if window.border { 2 } else { 0 })
                    .max(1),
                window.viewport.selection,
            ))
        })
        .collect::<std::collections::BTreeSet<_>>();
    ui.wrap_cache
        .borrow_mut()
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
            || matches!(
                content.kind,
                BufferKind::Header
                    | BufferKind::Status
                    | BufferKind::Candidates
                    | BufferKind::Agents
                    | BufferKind::Tasks
                    | BufferKind::Palette
            )
            || content.kind == BufferKind::Extension && !content.items.is_empty()
        {
            continue;
        }
        let inner = if window.border {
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
        );
        if ui
            .paragraphs
            .get(&placement.window)
            .is_some_and(|cache| cache.key == key)
        {
            continue;
        }
        let block_lines = block_lines(ui, window.buffer, inner.width.max(1));
        let lines = if let Some(lines) = &block_lines {
            lines.as_slice()
        } else if matches!(content.kind, BufferKind::Inbox | BufferKind::Extension)
            && !content.pages.is_empty()
        {
            &content.pages[view.selection.min(content.pages.len() - 1)]
        } else {
            &content.lines
        };
        let mut layouts = ui.wrap_cache.borrow_mut();
        let layout = layouts
            .entry((window.buffer, inner.width.max(1), view.selection))
            .or_default();
        layout.update(buffer.revision, inner.width.max(1), lines);
        let (range, scroll) = layout.visible(view.scroll as usize, inner.height as usize);
        let mut cells = ratatui::buffer::Buffer::empty(inner);
        cells.set_style(inner, Style::default().bg(BG).fg(INK));
        Paragraph::new(lines[range].to_vec())
            .wrap(Wrap { trim: false })
            .scroll((scroll, view.horizontal))
            .render(inner, &mut cells);
        blocks::restore_wide_backgrounds(&mut cells);
        ui.paragraphs
            .insert(placement.window, ParagraphCache { key, cells });
    }
}

pub fn prepare(ui: &mut Ui, area: Rect) {
    begin_prepare(ui, area);
    refresh_buffers(ui);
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
                .saturating_sub(if window.border { 2 } else { 0 })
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
    prepare_paragraphs(ui, area);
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
    let inset = u16::from(window.border);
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
    let border = if window.border { 2 } else { 0 };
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
    let width = area
        .width
        .saturating_sub(if window.border { 2 } else { 0 })
        .max(1);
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
    let buffer = &ui.desktop.buffer(window.buffer).unwrap().content;
    let view = &window.viewport;
    let border = if window.border { 2 } else { 0 };
    let block_lines = block_lines(ui, window.buffer, area.width.saturating_sub(border).max(1));
    let lines = if let Some(lines) = &block_lines {
        lines.as_slice()
    } else if matches!(buffer.kind, BufferKind::Inbox | BufferKind::Extension)
        && !buffer.pages.is_empty()
    {
        &buffer.pages[view.selection.min(buffer.pages.len() - 1)]
    } else {
        &buffer.lines
    };
    let width = area.width.saturating_sub(border).max(1);
    let revision = ui.desktop.buffer(window.buffer).unwrap().revision;
    let mut layouts = ui.wrap_cache.borrow_mut();
    let layout = layouts
        .entry((window.buffer, width, view.selection))
        .or_default();
    layout.update(revision, width, lines);
    let count = layout.count();
    count
        .saturating_sub(area.height.saturating_sub(border) as usize)
        .min(u16::MAX as usize) as u16
}
fn block_lines(
    ui: &Ui,
    buffer: crate::framework::BufferId,
    width: u16,
) -> Option<std::sync::Arc<Vec<Line<'static>>>> {
    let buffer_state = ui.desktop.buffer(buffer)?;
    if buffer_state.content.blocks.is_empty() {
        return None;
    }
    Some(
        ui.block_layouts
            .borrow_mut()
            .entry((buffer, width))
            .or_default()
            .update(buffer_state.revision, width, &buffer_state.content.blocks),
    )
}
/// 仅绘制已准备内容，不改变Desktop、候选、内容或光标状态
pub fn render(frame: &mut Frame, ui: &Ui) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BG).fg(INK)),
        area,
    );
    if area.width < 48 || area.height < 12 {
        frame.render_widget(
            Paragraph::new(
                "next-agents\nTerminal too small — resize to at least 48 × 12\nCtrl+D to exit",
            )
            .style(Style::default().fg(ACCENT)),
            area,
        );
        return;
    }
    let placements = ui.desktop.arrange(area);
    for placement in placements {
        if placement.area.width == 0 || placement.area.height == 0 {
            continue;
        }
        if placement.floating {
            frame.render_widget(Clear, placement.area);
        }
        render_window(frame, ui, placement.window, placement.area);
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
        buffer.content.items = projection
            .items
            .into_iter()
            .map(|item| ListItem::new(item.text).style(item.style))
            .collect();
        buffer.content.pages = projection.pages;
        buffer.revision = ui.snapshot.sequence;
    }
}
pub(crate) fn project_buffer(ui: &Ui, id: crate::framework::BufferId) -> content::Projection {
    let buffer = &ui.desktop.buffer(id).unwrap().content;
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
        content::build(ui, buffer.kind, buffer.agent, &buffer.query)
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
    if kind == BufferKind::Header || kind == BufferKind::Status {
        frame.render_widget(
            Paragraph::new(buffer.content.lines.clone()).style(Style::default().fg(
                if kind == BufferKind::Header {
                    ACCENT
                } else {
                    MUTED
                },
            )),
            area,
        );
        return;
    }
    if kind == BufferKind::Candidates {
        completion::render_completion(frame, ui, area);
        return;
    }
    let title = if buffer.content.offline {
        format!("{title} · 内容提供者离线")
    } else {
        title
    };
    let title = window.title.as_deref().unwrap_or(&title);
    let label = format!("{} W{} B{} ", title, id.0, window.buffer.0);
    let block = if window.border {
        panel(&label).border_style(Style::default().fg(if focused { ACCENT } else { MUTED }))
    } else {
        Block::default().style(Style::default().bg(BG).fg(INK))
    };
    let border = if window.border { 2 } else { 0 };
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
        frame.render_widget(
            Paragraph::new(editor.wrapped_lines(width).join("\n"))
                .scroll((scroll, 0))
                .block(block),
            area,
        );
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
    if (kind == BufferKind::Extension && !buffer.content.items.is_empty())
        || matches!(
            kind,
            BufferKind::Agents | BufferKind::Tasks | BufferKind::Palette
        )
    {
        let selection = window
            .viewport
            .selection
            .min(buffer.content.items.len().saturating_sub(1));
        frame.render_stateful_widget(
            List::new(buffer.content.items.clone())
                .highlight_symbol("▸ ")
                .highlight_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
                .block(block),
            area,
            &mut ListState::default().with_selected(Some(selection)),
        );
        return;
    }
    let view = &window.viewport;
    if let Some(cache) = ui.paragraphs.get(&id)
        && cache.key
            == (
                window.buffer,
                buffer.revision,
                block.inner(area),
                view.scroll,
                view.horizontal,
                view.selection,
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
    let inner = block.inner(area);
    let prepared = ui
        .wrap_cache
        .borrow()
        .get(&(window.buffer, inner.width.max(1), view.selection))
        .map(|layout| layout.screen_lines(view.scroll as usize, inner.height as usize));
    let (lines, scroll) = prepared.unwrap_or_else(|| {
        let block_lines = ui
            .block_layouts
            .borrow()
            .get(&(window.buffer, block.inner(area).width.max(1)))
            .map(|layout| layout.lines());
        let lines = if let Some(lines) = block_lines {
            lines.as_ref().clone()
        } else if matches!(kind, BufferKind::Inbox | BufferKind::Extension)
            && !buffer.content.pages.is_empty()
        {
            buffer.content.pages[window
                .viewport
                .selection
                .min(buffer.content.pages.len() - 1)]
            .clone()
        } else {
            buffer.content.lines.clone()
        };
        (lines, view.scroll)
    });
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(
        paragraph.scroll((scroll, view.horizontal)).block(block),
        area,
    );
}
fn panel(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(safe(title))
        .style(Style::default().bg(BG).fg(INK))
        .border_style(Style::default().fg(MUTED))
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
fn styled_text(text: &str) -> Vec<Line<'static>> {
    let mut code = false;
    text.lines()
        .map(|line| {
            let line = safe(line);
            let style = if line.starts_with("```") {
                code = !code;
                Style::default().fg(MUTED)
            } else if code {
                Style::default().fg(Color::Rgb(193, 199, 155))
            } else if line.starts_with('+') {
                Style::default().fg(ACCENT)
            } else if line.starts_with('-') {
                Style::default().fg(Color::LightRed)
            } else if line.starts_with('#') {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(INK)
            };
            Line::styled(line, style)
        })
        .collect()
}
