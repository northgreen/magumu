//! 内容准备与只读绘制的分界；缓存是派生画面，Desktop才是视口和布局权威
//!
//! 生产长内容经layout_jobs/scene_jobs计算池准备，paint只复制可见单元格。
//! 主题/焦点只改变paint键；迟到布局不得覆盖用户最新滚动或丢失旧阅读锚点
use crate::{framework::WindowId, state::Ui, workspace::BufferKind};
mod backdrop;
pub(crate) mod blocks;
pub(crate) mod buffer_tabs;
mod chrome;
mod completion;
pub(crate) mod content;
pub(crate) mod layout_jobs;
pub(crate) mod markdown;
mod palette;
pub(crate) mod scene_jobs;
mod separators;
#[cfg(test)]
mod task_graph_tests;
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
    owner: Option<composition_core::BindingId>,
}
fn prepare_document_frames(ui: &mut Ui, area: Rect) {
    let placements = ui.desktop.arrange(area);
    let visible = placements
        .iter()
        .map(|placement| placement.window)
        .collect::<std::collections::BTreeSet<_>>();
    // 切Tab保留最后成功画面；真正关闭窗口才移除，隐藏帧最多16份。
    let live = ui
        .desktop
        .windows()
        .map(|w| w.id)
        .collect::<std::collections::BTreeSet<_>>();
    let mut hidden_frames = 0;
    ui.document_frames.retain(|id, _| {
        if visible.contains(id) {
            return true;
        }
        hidden_frames += 1;
        live.contains(id) && hidden_frames <= 16
    });
    let layout_keys = placements
        .iter()
        .filter_map(|placement| {
            let window = ui.desktop.window(placement.window)?;
            Some((
                window.buffer,
                window.content_rect(placement.area).width.max(1),
                window.viewport.selection,
            ))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let buffers = ui
        .desktop
        .buffers()
        .map(|b| b.id)
        .collect::<std::collections::BTreeSet<_>>();
    let mut hidden_charge = 0usize;
    let mut hidden_layouts = 0;
    ui.wrap_cache.borrow_mut().retain(|key, layout| {
        if layout_keys.contains(key) {
            return true;
        }
        hidden_charge = hidden_charge.saturating_add(layout.cache_charge());
        hidden_layouts += 1;
        buffers.contains(&key.0)
            && hidden_layouts <= 16
            && hidden_charge <= 128 * 1024 * 1024
    });
    ui.document_failures
        .retain(|key, _| layout_keys.contains(key));
    let retained = ui
        .wrap_cache
        .borrow()
        .keys()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    ui.block_layouts.borrow_mut().retain(|(buffer, width), _| {
        retained.iter().any(|(id, w, _)| id == buffer && w == width)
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
        let inner = window.content_rect(placement.area);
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
            .is_some_and(|cache| {
                cache.key == key && cache.owner == content.provider
            })
        {
            continue;
        }
        let layouts = ui.wrap_cache.borrow();
        let Some(layout) =
            layouts.get(&(window.buffer, inner.width.max(1), view.selection))
        else {
            continue;
        };
        // 其他窗口仍在准备时，旧索引只能保留原版本画面。
        if !layout.current(buffer.revision) {
            continue;
        }
        let theme = theme(ui)
            .with_focus(ui.desktop.focused() == Some(placement.window));
        let mut cells =
            layout.paint(inner, view.scroll as usize, view.horizontal, &theme);
        if let Some(previous) = ui.document_frames.get(&placement.window) {
            crate::scene::paint::preserve_wide_transitions(
                &previous.cells,
                &mut cells,
            );
        }
        ui.document_frames.insert(
            placement.window,
            DocumentFrame {
                key,
                cells,
                owner: content.provider,
            },
        );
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
    ui.sync_which_key();
    ui.refresh_keymap_browser();
}
pub(crate) fn finish_prepare(ui: &mut Ui, area: Rect) {
    crate::workspace::selection::reconcile(ui);
    ui.selected_tools
        .retain(|id, _| ui.desktop.window(*id).is_some());
    ui.window_agents
        .retain(|id, _| ui.desktop.window(*id).is_some());
    ui.scroll_bounds
        .retain(|id, _| ui.desktop.window(*id).is_some());
    for placement in ui.desktop.arrange(area) {
        if placement.area.width > 0 && placement.area.height > 0 {
            let window = ui.desktop.window(placement.window).unwrap();
            let buffer = ui.desktop.buffer(window.buffer).unwrap();
            let width = window.content_rect(placement.area).width.max(1);
            // 新宽度或正文的排版仍在等待时，保留最后成功视口及其坐标空间。
            // 缺失索引若被当成空正文，会把 scroll 清零并重新开启尾部跟随。
            if buffer.content.pane.is_none()
                && buffer.content.scene.is_none()
                && buffer.content.kind != BufferKind::Candidates
                && !ui
                    .wrap_cache
                    .borrow()
                    .get(&(window.buffer, width, window.viewport.selection))
                    .is_some_and(|layout| layout.current(buffer.revision))
            {
                continue;
            }
            let viewport =
                prepared_viewport(ui, placement.window, placement.area);
            let previous =
                ui.desktop.window(placement.window).unwrap().viewport.scroll;
            ui.desktop.map_reading_scroll(
                placement.window,
                previous,
                viewport.scroll,
            );
            *ui.desktop.viewport_mut(placement.window).unwrap() = viewport;
            let window = ui.desktop.window(placement.window).unwrap();
            let buffer = window.buffer;
            let width = window.content_rect(placement.area).width.max(1);
            let page = window.viewport.selection;
            if ui.desktop.buffer(buffer).unwrap().content.pane.is_none() {
                let revision = ui.desktop.buffer(buffer).unwrap().revision;
                let max = paragraph_scroll_limit(
                    ui,
                    placement.window,
                    placement.area,
                );
                crate::components::history_pages::layout_ready(
                    ui,
                    placement.window,
                    revision,
                    max,
                );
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
    let inner = window.content_rect(place.area);
    if !inner.contains((x, y).into()) {
        return None;
    }
    let displayed = ui.document_frames.get(&id)?;
    let key = (
        window.buffer,
        buffer.revision,
        inner,
        window.viewport.scroll,
        window.viewport.horizontal,
        window.viewport.selection,
        theme(ui).revision,
        ui.desktop.focused() == Some(id),
    );
    if displayed.key != key || displayed.owner != buffer.content.provider {
        return None;
    }
    let width = inner.width.max(1);
    let wrapped = ui.wrap_cache.borrow();
    let wrapped =
        wrapped.get(&(window.buffer, width, window.viewport.selection))?;
    let layouts = ui.block_layouts.borrow();
    let layout = layouts.get(&(window.buffer, width))?;
    if !wrapped.current(buffer.revision) || !layout.current(buffer.revision) {
        return None;
    }
    layout.tool_at_line(
        wrapped.logical_line(
            window.viewport.scroll as usize + (y - inner.y) as usize,
        ),
    )
}
/// 只从同修订的已展示图布局命中真实 ID，缩放或快照过渡期间拒绝猜测。
pub(crate) fn task_at(
    ui: &Ui,
    id: WindowId,
    x: u16,
    y: u16,
) -> Option<magumu_session_api::Id> {
    let window = ui.desktop.window(id)?;
    let buffer = ui.desktop.buffer(window.buffer)?;
    let placement = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|p| p.window == id)?;
    let inner = window.content_rect(placement.area);
    if buffer.content.kind != BufferKind::Tasks
        || !inner.contains((x, y).into())
    {
        return None;
    }
    let displayed = ui.document_frames.get(&id)?;
    let key = (
        window.buffer,
        buffer.revision,
        inner,
        window.viewport.scroll,
        window.viewport.horizontal,
        window.viewport.selection,
        theme(ui).revision,
        ui.desktop.focused() == Some(id),
    );
    if displayed.key != key || displayed.owner != buffer.content.provider {
        return None;
    }
    let cache = ui.wrap_cache.borrow();
    let layout = cache.get(&(
        window.buffer,
        inner.width.max(1),
        window.viewport.selection,
    ))?;
    if !layout.current(buffer.revision) {
        return None;
    }
    let logical = layout.logical_line(
        usize::from(window.viewport.scroll) + usize::from(y - inner.y),
    );
    let index = layout
        .task_nodes
        .partition_point(|(range, _)| range.end <= logical);
    layout
        .task_nodes
        .get(index)
        .filter(|(range, _)| range.contains(&logical))
        .map(|(_, id)| *id)
}

fn prepared_viewport(
    ui: &Ui,
    id: WindowId,
    area: Rect,
) -> crate::framework::Viewport {
    if let Some(viewport) = ui.group_form_viewport(id, area) {
        return viewport;
    }
    let window = ui.desktop.window(id).unwrap();
    let buffer = &ui.desktop.buffer(window.buffer).unwrap().content;
    let mut view = window.viewport.clone();
    let inner = window.content_rect(area);
    if buffer.pane.is_some() {
        let mut editor = buffer.pane.as_ref().unwrap().editor.clone();
        editor.cursor = view.cursor.min(editor.text.len());
        while !editor.text.is_char_boundary(editor.cursor) {
            editor.cursor -= 1;
        }
        let (_, row) = editor.position(inner.width.max(1) as usize);
        if view.follow {
            view.scroll = row
                .saturating_sub(inner.height.max(1) as usize - 1)
                .min(u16::MAX as usize) as u16;
        }
        return view;
    }
    if (buffer.kind == BufferKind::Extension && !buffer.items.is_empty())
        || matches!(
            buffer.kind,
            BufferKind::Agents
                | BufferKind::Tasks
                | BufferKind::Palette
                | BufferKind::Buffers
        )
    {
        view.selection =
            view.selection.min(buffer.items.len().saturating_sub(1));
        // 任务详情可超过一屏；同一选择只夹紧边界，保留用户阅读位置。
        let same_task_selection = buffer.kind == BufferKind::Tasks
            && ui.document_frames.get(&id).is_some_and(|frame| {
                frame.key.0 == window.buffer && frame.key.5 == view.selection
            });
        if same_task_selection {
            view.scroll = view.scroll.min(paragraph_scroll_limit(ui, id, area));
            return view;
        }
        let width = inner.width.max(1);
        let height = usize::from(inner.height);
        if let Some(layout) =
            ui.wrap_cache
                .borrow()
                .get(&(window.buffer, width, view.selection))
        {
            let range = layout.task_selection.clone().unwrap_or_else(|| {
                let start = buffer.items[..view.selection]
                    .iter()
                    .map(|item| item.line_count())
                    .sum::<usize>()
                    + if buffer.kind == BufferKind::Agents {
                        buffer.lines.len()
                    } else {
                        0
                    };
                let count = buffer
                    .items
                    .get(view.selection)
                    .map_or(1, |item| item.line_count());
                start..start + count
            });
            let logical_start =
                if layout.task_selection.is_some() && range.start == 1 {
                    0
                } else {
                    range.start
                };
            let start = layout.screen_line(logical_start);
            let end = layout.screen_line(range.end);
            let scroll = usize::from(view.scroll);
            if start < scroll || end.saturating_sub(start) > height {
                view.scroll = start.min(u16::MAX as usize) as u16;
            } else if end > scroll.saturating_add(height) {
                view.scroll =
                    end.saturating_sub(height).min(u16::MAX as usize) as u16;
            }
        }
        return view;
    }
    // Prepare与输入共用边界；跟随是窗口状态，不随共享Buffer复制给其他窗口
    let max = paragraph_scroll_limit(ui, id, area);
    let moving = ui.scroll_motions.contains_key(&(id, window.buffer, None));
    if buffer.kind == BufferKind::Conversation && view.follow && !moving {
        view.scroll = max;
    } else {
        view.scroll = view.scroll.min(max);
        if buffer.kind == BufferKind::Conversation
            && view.scroll == max
            && !moving
            && crate::components::history_pages::at_tail(ui, window.buffer)
        {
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
    let width = window.content_rect(area).width.max(1);
    // 读取最近已展示画面的边界；新内容在后台排版时，收键不能同步重算整段历史
    Some(
        ui.scroll_bounds
            .get(&id)
            .filter(|(buffer, w, page, _)| {
                *buffer == window.buffer
                    && *w == width
                    && *page == window.viewport.selection
            })
            .map_or(0, |(_, _, _, max)| *max),
    )
}

fn paragraph_scroll_limit(ui: &Ui, id: WindowId, area: Rect) -> u16 {
    let window = ui.desktop.window(id).unwrap();
    let view = &window.viewport;
    let inner = window.content_rect(area);
    let width = inner.width.max(1);
    let count = ui
        .wrap_cache
        .borrow()
        .get(&(window.buffer, width, view.selection))
        .map_or(0, |layout| layout.count());
    count
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16
}
/// 仅绘制已准备内容，不改变Desktop、候选、内容或光标状态
pub fn render(frame: &mut Frame, ui: &Ui) {
    let area = frame.area();
    let surface = theme(ui).style("ui.surface");
    // Frame的Buffer恰好覆盖area，顺序访问避免空Block逐坐标重复求索引。
    for cell in &mut frame.buffer_mut().content {
        cell.set_style(surface);
    }
    if area.width < 48 || area.height < 12 {
        frame.render_widget(
            Paragraph::new(concat!(
                "magumu\nTerminal too small — ",
                "resize to at least 48 × 12\nCtrl+D to exit"
            ))
            .style(theme(ui).style("ui.accent")),
            area,
        );
        return;
    }
    let placements = ui.desktop.arrange(area);
    separators::draw(
        frame.buffer_mut(),
        &ui.desktop.separators(area),
        theme(ui).style("ui.border.unfocused"),
    );
    let dim_before = placements.iter().rposition(|placement| {
        placement.floating
            && ui.desktop.window(placement.window).is_some_and(|window| {
                window.options.backdrop == crate::framework::Backdrop::Dim
            })
    });
    for (index, placement) in placements.into_iter().enumerate() {
        if placement.area.width == 0 || placement.area.height == 0 {
            continue;
        }
        if dim_before == Some(index) {
            backdrop::dim(
                frame.buffer_mut(),
                area,
                theme(ui).style("ui.backdrop"),
            );
        }
        if placement.floating {
            let panel = ui
                .desktop
                .window(placement.window)
                .and_then(|view| ui.desktop.buffer(view.buffer))
                .is_some_and(|buffer| {
                    buffer.content.kind == BufferKind::Palette
                });
            if panel {
                let shadow = Rect::new(
                    placement.area.x.saturating_add(1),
                    placement.area.y.saturating_add(1),
                    placement.area.width,
                    placement.area.height,
                )
                .intersection(area);
                backdrop::dim(
                    frame.buffer_mut(),
                    shadow,
                    theme(ui).style("ui.backdrop"),
                );
            }
            frame.render_widget(Clear, placement.area);
        }
        if ui.render_project_review(frame, placement.window, placement.area) {
            continue;
        }
        if ui.render_group_form(frame, placement.window, placement.area) {
            continue;
        }
        render_window(frame, ui, placement.window, placement.area);
    }
    ui.render_notifications(frame);
}

fn refresh_buffers(ui: &mut Ui) {
    let sidebar_generation = ui.sidebar_generation();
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
        if kind == BufferKind::Agents
            && ui.sidebar.sync_stamps.get(&id) == Some(&sidebar_generation)
        {
            continue;
        }
        if matches!(kind, BufferKind::Editor | BufferKind::Candidates) {
            continue;
        }
        if matches!(kind, BufferKind::Extension | BufferKind::Terminal) {
            continue;
        }
        let mut projection = project_buffer(ui, id);
        crate::workspace::buffers::preserve_selection(
            ui,
            id,
            &mut projection.items,
        );
        let buffer = ui.desktop.buffer_mut(id).unwrap();
        buffer.content.blocks = projection.blocks;
        buffer.content.lines = projection.lines;
        buffer.content.items = projection.items.into_iter().collect();
        buffer.content.pages = projection.pages;
        buffer.revision = if kind == BufferKind::Agents {
            ui.sidebar.sync_stamps.insert(id, sidebar_generation);
            buffer.revision.saturating_add(1)
        } else {
            ui.snapshot.sequence
        };
    }
}
pub(crate) fn project_buffer(
    ui: &Ui,
    id: crate::framework::BufferId,
) -> content::Projection {
    let buffer = &ui.desktop.buffer(id).unwrap().content;
    if matches!(
        buffer.kind,
        BufferKind::Conversation
            | BufferKind::Mail
            | BufferKind::Tools
            | BufferKind::Diff
            | BufferKind::Summary
            | BufferKind::Prompt
    ) {
        crate::scene::statistics::content();
    }
    if buffer.kind == BufferKind::Conversation {
        content::Projection {
            blocks: buffer
                .agent
                .map(|agent| {
                    content::conversation::build_for_buffer(ui, agent, Some(id))
                })
                .unwrap_or_default(),
            lines: vec![],
            items: vec![],
            pages: vec![],
        }
    } else if buffer.kind == BufferKind::Palette {
        let query = buffer.query.to_lowercase();
        let items = crate::command_panel::candidates(ui, &query)
            .into_iter()
            .map(|command| {
                content::ContentItem::new(format!(
                    "{} · {}\n{}\n参数：{} · Tab补全 · :: JSON参数",
                    command.name,
                    command.id,
                    command.description,
                    crate::command_panel::parameters_label(&command.parameters),
                ))
            })
            .collect();
        content::Projection {
            blocks: vec![],
            lines: styled_text(
                &ui.translation.fields("palette-filter", [("query", query)]),
            ),
            items,
            pages: vec![],
        }
    } else if matches!(buffer.kind, BufferKind::Tools | BufferKind::Diff)
        && let Some(projection) = content::tool_details::historical(ui, id)
    {
        projection
    } else {
        content::build(
            ui,
            buffer.kind,
            buffer.agent,
            &buffer.query,
            buffer.tool_reference.as_ref(),
        )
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
        BufferKind::Conversation if buffer.content.agent.is_none() => {
            format!(" {} ", buffer.title)
        }
        BufferKind::Conversation => format!(
            " {} ",
            ui.translation.fields(
                "window-conversation",
                [("agent", buffer.content.agent.unwrap().to_string()),]
            )
        ),
        BufferKind::Editor => agent
            .map(|a| {
                format!(
                    " {} · {} · {} ",
                    a.name,
                    a.model,
                    a.workspace.display()
                )
            })
            .unwrap_or_else(|| ui.translation.label("window-input")),
        BufferKind::Agents => ui.translation.label("window-agents"),
        BufferKind::Tasks => ui.translation.label("window-tasks"),
        BufferKind::Inbox => ui.translation.label("window-inbox"),
        BufferKind::Runtime => ui.translation.label("window-runtime"),
        BufferKind::Palette => ui.translation.fields(
            "window-palette",
            [("query", buffer.content.query.clone())],
        ),
        BufferKind::Tools => ui.translation.label("window-tools"),
        BufferKind::Diff => ui.translation.label("window-diff"),
        BufferKind::Summary => ui.translation.label("window-summary"),
        BufferKind::Prompt => ui.translation.label("window-prompt"),
        BufferKind::Buffers => ui.translation.fields(
            "window-buffers",
            [("query", buffer.content.query.clone())],
        ),
        _ => buffer.title.clone(),
    };
    if kind == BufferKind::Candidates {
        completion::render_completion(frame, ui, area, &window);
        buffer_tabs::draw(frame, ui, &window, area);
        return;
    }
    if kind == BufferKind::Palette {
        palette::draw(frame, ui, id, area);
        buffer_tabs::draw(frame, ui, &window, area);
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
    let label = if window.options.title {
        title.to_owned()
    } else {
        String::new()
    };
    let block = if window.options.border {
        panel(ui, &label).border_style(theme(ui).style(if focused {
            "ui.border.focused"
        } else {
            "ui.border.unfocused"
        }))
    } else {
        Block::default().style(theme(ui).style("ui.surface"))
    };
    let inner = window.content_rect(area);
    frame.render_widget(block.clone(), area);
    buffer_tabs::draw(frame, ui, &window, area);
    if kind == BufferKind::Terminal {
        crate::embedded_terminal::draw(frame, ui, id, inner);
        return;
    }
    if matches!(kind, BufferKind::Header | BufferKind::Status)
        && buffer.content.scene.is_none()
    {
        chrome::draw(frame, ui, inner, kind, &buffer.content.lines);
        return;
    }
    if window.options.title && !window.options.border && area.height > 0 {
        frame.render_widget(
            Paragraph::new(label).style(theme(ui).style("ui.muted")),
            Rect::new(area.x, area.y, area.width, 1),
        );
    }
    if buffer.content.pane.is_some() {
        if let Some(label) = buffer
            .content
            .agent
            .and_then(|agent| crate::feedback::label(ui, agent))
        {
            let caption =
                Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), 1);
            frame.render_widget(
                Paragraph::new(label)
                    .style(theme(ui).style("execution.feedback")),
                caption,
            );
        }
        let inner = crate::images::geometry::editor_text(
            inner,
            !buffer.content.pane.as_ref().unwrap().attachments.is_empty(),
        );
        let mut editor = buffer.content.pane.as_ref().unwrap().editor.clone();
        editor.cursor = window.viewport.cursor.min(editor.text.len());
        while !editor.text.is_char_boundary(editor.cursor) {
            editor.cursor -= 1;
        }
        let width = inner.width.max(1) as usize;
        let (col, row) = editor.position(width);
        let height = inner.height.max(1) as usize;
        let scroll = if window.viewport.follow {
            row.saturating_sub(height - 1).min(u16::MAX as usize) as u16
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
        let selected = crate::vim::paint::selected(
            ui,
            id,
            &editor,
            width,
            theme(ui).style("ui.mode"),
        );
        let paragraph = if let Some(mut selected) = selected {
            let wrapped = editor.wrapped_lines(width).join("\n");
            let suffix = input.strip_prefix(&wrapped).unwrap_or("");
            if let Some(line) = selected.lines.last_mut() {
                line.spans.push(ratatui::text::Span::raw(suffix.to_owned()));
            }
            Paragraph::new(selected)
        } else {
            Paragraph::new(input)
        };
        frame.render_widget(paragraph.scroll((scroll, 0)), inner);
        if focused
            && row >= scroll as usize
            && row < (scroll as usize + height)
            && inner.width > 0
            && inner.height > 0
        {
            frame.set_cursor_position((
                inner.x + (col as u16).min(inner.width.saturating_sub(1)),
                inner.y + (row - scroll as usize) as u16,
            ));
        }
        return;
    }
    if buffer.content.scene.is_some() {
        scene_jobs::draw(frame, ui, id, inner);
        return;
    }
    let view = &window.viewport;
    if let Some(cache) = ui.document_frames.get(&id)
        && cache.owner == buffer.content.provider
        && cache.key
            == (
                window.buffer,
                // 新revision尚在计算时继续复制旧成功帧；不能每次绘制重paint
                // 整份旧历史。owner/几何/视口/主题/焦点仍须精确匹配。
                cache.key.1,
                inner,
                view.scroll,
                view.horizontal,
                view.selection,
                theme(ui).revision,
                focused,
            )
    {
        crate::scene::paint::copy_cells(
            &cache.cells,
            frame.buffer_mut(),
            inner,
        );
        crate::workspace::selection::paint(ui, id, frame.buffer_mut());
        return;
    }
    // 等待后台新内容时仍保留原单元格；绘制路径不能重新排版或复制全部历史
    if let Some(layout) = ui.wrap_cache.borrow().get(&(
        window.buffer,
        inner.width.max(1),
        view.selection,
    )) {
        let theme = theme(ui).with_focus(focused);
        // A history extension keeps the old layout's coordinates until its
        // replacement lands. A seek clears those bounds and holds the frame.
        let history_scroll = ui.scroll_bounds.get(&id).is_some_and(
            |(bound_buffer, width, page, _)| {
                *bound_buffer == window.buffer
                    && *width == inner.width.max(1)
                    && *page == view.selection
                    && buffer.content.agent.is_some_and(|agent| {
                        crate::components::history_pages::managed_agent(
                            ui, agent,
                        )
                    })
            },
        );
        if !layout.current(buffer.revision)
            && !history_scroll
            && let Some(previous) = ui.document_frames.get(&id)
            && previous.key.0 == window.buffer
            && previous.owner == buffer.content.provider
        {
            crate::scene::paint::copy_cells(
                &previous.cells,
                frame.buffer_mut(),
                inner,
            );
            return;
        }
        let scroll = usize::from(view.scroll)
            .min(layout.count().saturating_sub(usize::from(inner.height)));
        let mut cells = layout.paint(inner, scroll, view.horizontal, &theme);
        if let Some(previous) = ui.document_frames.get(&id) {
            crate::scene::paint::preserve_wide_transitions(
                &previous.cells,
                &mut cells,
            );
        }
        crate::scene::paint::copy_cells(&cells, frame.buffer_mut(), inner);
        crate::workspace::selection::paint(ui, id, frame.buffer_mut());
        return;
    }
    if let Some(cache) = ui.document_frames.get(&id)
        && cache.key.0 == window.buffer
        && cache.owner == buffer.content.provider
    {
        crate::scene::paint::copy_cells(
            &cache.cells,
            frame.buffer_mut(),
            inner,
        );
        crate::workspace::selection::paint(ui, id, frame.buffer_mut());
    }
}
pub(crate) fn document_lines(
    content: &crate::workspace::AppBuffer,
    selection: usize,
) -> std::borrow::Cow<'_, [Line<'static>]> {
    if content.kind == BufferKind::Tasks {
        return std::borrow::Cow::Owned(
            crate::task_graph::layout(&content.items, selection, 80).lines,
        );
    }
    if matches!(content.kind, BufferKind::Header | BufferKind::Status) {
        let mut lines = content.lines.clone();
        for line in &mut lines {
            line.overflow = crate::scene::Overflow::Clip;
        }
        return std::borrow::Cow::Owned(lines);
    }
    if content.kind == BufferKind::Agents {
        let mut lines = content.lines.clone();
        for (index, item) in content.items.iter().enumerate() {
            if let Some(rows) = &item.styled_lines {
                lines.extend(rows.iter().cloned().map(|mut line| {
                    if index == selection {
                        line.style = crate::scene::text::Style::group(
                            "sidebar.selected",
                        );
                    }
                    line
                }));
            } else {
                lines.extend(item.display_lines(index == selection));
            }
        }
        return std::borrow::Cow::Owned(lines);
    }
    if !content.items.is_empty() {
        let mut lines = Vec::new();
        for (index, item) in content.items.iter().enumerate() {
            lines.extend(item.display_lines(index == selection));
        }
        return std::borrow::Cow::Owned(lines);
    }
    if !content.pages.is_empty() {
        return std::borrow::Cow::Borrowed(
            &content.pages[selection.min(content.pages.len() - 1)],
        );
    }
    std::borrow::Cow::Borrowed(&content.lines)
}
pub(crate) fn theme(
    ui: &Ui,
) -> std::sync::Arc<crate::scene::highlight::ResolvedTheme> {
    if let Some(appearance) = &ui.appearance {
        return appearance.theme();
    }
    static DEFAULT: std::sync::OnceLock<
        std::sync::Arc<crate::scene::highlight::ResolvedTheme>,
    > = std::sync::OnceLock::new();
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
        .title_alignment(ratatui::layout::Alignment::Center)
        .style(theme(ui).style("ui.surface"))
        .border_style(theme(ui).style("ui.muted"))
}
pub(crate) fn safe(text: &str) -> String {
    if !text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return text.to_owned();
    }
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

#[cfg(test)]
mod stable_frame_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]
        #[test]
        fn window_titles_are_centered(
            title in "[a-z]{1,16}", width in 30u16..120,
        ) {
            let ui = Ui::new(Default::default());
            let area = Rect::new(0, 0, width, 5);
            let mut cells = ratatui::buffer::Buffer::empty(area);
            ratatui::widgets::Widget::render(
                panel(&ui, &title), area, &mut cells,
            );
            let row = (0..width).map(|x| cells[(x, 0)].symbol())
                .collect::<String>();
            let start = row.chars().position(|c| c.is_ascii_lowercase())
                .expect("窗口标题应当可见");
            prop_assert_eq!(start, (usize::from(width) - title.len()) / 2);
        }
    }

    #[test]
    fn cleaning_fast_path_preserves_exact_control_character_mapping() {
        for text in ["中文 clean \n\t", "", "\u{85}\u{1b}[31m正文\0", "👩‍💻"]
        {
            let expected = text
                .chars()
                .map(|c| {
                    if c.is_control() && c != '\n' && c != '\t' {
                        '�'
                    } else {
                        c
                    }
                })
                .collect::<String>();
            assert_eq!(safe(text), expected);
        }
    }
    #[test]
    fn pending_revision_reuses_successful_cells_without_repainting_old_layout()
    {
        let mut ui = Ui::new(magumu_session_api::Snapshot::default());
        ui.select_view(crate::View::Tasks).unwrap();
        let area = Rect::new(0, 0, 120, 40);
        prepare(&mut ui, area);
        let window = ui
            .desktop
            .windows()
            .find(|window| {
                ui.desktop.buffer(window.buffer).unwrap().content.kind
                    == BufferKind::Tasks
            })
            .unwrap()
            .id;
        let buffer = ui.desktop.window(window).unwrap().buffer;
        let cache = ui.document_frames.get_mut(&window).unwrap();
        let position = (cache.cells.area.x, cache.cells.area.y);
        cache.cells[position].set_symbol("F");
        ui.desktop.buffer_mut(buffer).unwrap().revision += 1;
        ui.desktop.viewport_mut(window).unwrap().scroll = u16::MAX;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40))
                .unwrap();
        terminal.draw(|frame| render(frame, &ui)).unwrap();
        assert_eq!(terminal.backend().buffer()[position].symbol(), "F");
        // 新成功批次才替换旧帧，原布局和新正文语义保持一致。
        ui.snapshot.sequence += 1;
        prepare(&mut ui, area);
        terminal.draw(|frame| render(frame, &ui)).unwrap();
        assert_ne!(terminal.backend().buffer()[position].symbol(), "F");
    }
}
