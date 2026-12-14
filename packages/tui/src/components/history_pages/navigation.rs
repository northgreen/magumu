//! Move in the last prepared layout while adjacent sources are loading.
use super::*;

pub(crate) fn action(ui: &mut Ui, action: &str) -> bool {
    let intent = match action {
        "ui.scroll.top" => Intent::Head,
        "ui.scroll.bottom" => Intent::Tail,
        _ => return false,
    };
    let Some(window) =
        ui.desktop.focused().and_then(|id| ui.desktop.window(id))
    else {
        return false;
    };
    if window.output_selection.mode != crate::framework::OutputMode::Browse {
        return false;
    }
    let Some(controller) = ui.history_pages.entries.get_mut(&window.buffer)
    else {
        return false;
    };
    if controller.memory {
        return false;
    }
    controller.follow = matches!(intent, Intent::Tail);
    controller.intent = Some(intent);
    controller.direction = None;
    for scrolling in controller.scrolling.values_mut() {
        scrolling.deferred = 0;
    }
    true
}

pub(crate) fn scroll(ui: &mut Ui, window: WindowId, delta: i32) -> bool {
    let Some((buffer, limit)) = view_bounds(ui, window) else {
        return false;
    };
    if delta == 0 {
        return false;
    }
    if !ui
        .history_pages
        .entries
        .get(&buffer)
        .is_some_and(|c| !c.memory && c.error.is_none())
    {
        return false;
    }
    ui.finish_scroll(window);
    let c = ui.history_pages.entries.get_mut(&buffer).unwrap();
    let scrolling = c.scrolling.entry(window).or_default();
    let delta = delta.saturating_add(scrolling.deferred);
    scrolling.deferred = 0;
    if scrolling.revision.is_none() {
        scrolling.deferred = delta;
        return true;
    }
    move_view(ui, buffer, window, limit, delta);
    true
}

/// Keep animated PageUp/PageDown within the prepared range. Their movement
/// across a cold edge uses the same remainder as a line or wheel event.
pub(crate) fn page(ui: &mut Ui, window: WindowId, delta: i32) -> bool {
    let Some((buffer, limit)) = view_bounds(ui, window) else {
        return false;
    };
    let Some(c) = ui.history_pages.entries.get_mut(&buffer) else {
        return false;
    };
    if c.memory || c.error.is_some() || delta == 0 {
        return false;
    }
    let backwards = delta < 0;
    let target = ui
        .scroll_motions
        .get(&(window, buffer, None))
        .map(|moving| moving.motion.target as i32)
        .unwrap_or_else(|| {
            i32::from(ui.desktop.window(window).unwrap().viewport.scroll)
        })
        .saturating_add(delta);
    let Some(state) = c.scrolling.get(&window) else {
        return scroll(ui, window, delta);
    };
    let clamped = target.clamp(0, i32::from(limit));
    if state.deferred != 0
        || (state.edges.has_more(backwards) && target != clamped)
    {
        ui.finish_scroll(window);
        return scroll(ui, window, delta);
    }
    let edges = state.edges;
    note_direction(c, edges, limit, backwards, clamped);
    false
}

fn view_bounds(ui: &Ui, window: WindowId) -> Option<(BufferId, u16)> {
    let view = ui.desktop.window(window)?;
    let limit = ui
        .scroll_bounds
        .get(&window)
        .filter(|(buffer, _, page, _)| {
            *buffer == view.buffer && *page == view.viewport.selection
        })
        .map_or(0, |(_, _, _, max)| *max);
    Some((view.buffer, limit))
}

/// Bind edge flags to the document that actually supplied the new layout.
pub(crate) fn projected(ui: &mut Ui, buffer: BufferId, revision: u64) {
    if let Some(c) = ui.history_pages.entries.get_mut(&buffer)
        && !c.memory
    {
        c.projected = Some((revision, c.visible.edges));
    }
}

/// The new layout already maps the reader to the same source position.
pub(crate) fn layout_ready(
    ui: &mut Ui,
    window: WindowId,
    revision: u64,
    limit: u16,
) {
    let buffer = ui.desktop.window(window).unwrap().buffer;
    let Some(c) = ui.history_pages.entries.get_mut(&buffer) else {
        return;
    };
    let Some((_, edges)) =
        c.projected.filter(|(version, _)| *version == revision)
    else {
        return;
    };
    let scrolling = c.scrolling.entry(window).or_default();
    if scrolling.revision == Some(revision) {
        return;
    }
    scrolling.revision = Some(revision);
    scrolling.edges = edges;
    let deferred = std::mem::take(&mut scrolling.deferred);
    move_view(ui, buffer, window, limit, deferred);
}

fn move_view(
    ui: &mut Ui,
    buffer: BufferId,
    window: WindowId,
    limit: u16,
    delta: i32,
) {
    if delta == 0 {
        return;
    }
    let c = ui.history_pages.entries.get_mut(&buffer).unwrap();
    let scrolling = c.scrolling.get_mut(&window).unwrap();
    let view = ui.desktop.viewport_mut(window).unwrap();
    let target = i32::from(view.scroll.min(limit)).saturating_add(delta);
    let scroll = target.clamp(0, i32::from(limit));
    let backwards = delta < 0;
    let edges = scrolling.edges;
    let current = i32::from(view.scroll.min(limit));
    // Keep an input indivisible at a cold edge. Once the layout includes
    // the adjacent text, replay the entire movement from the same anchor.
    let scroll = if scroll != target && edges.has_more(backwards) {
        scrolling.deferred = delta;
        current
    } else {
        scroll
    };
    view.scroll = scroll as u16;
    note_direction(c, edges, limit, backwards, scroll);
    view.follow = c.follow && !edges.newer && view.scroll == limit;
}

fn note_direction(
    c: &mut Controller,
    edges: Edges,
    limit: u16,
    backwards: bool,
    scroll: i32,
) {
    let more = edges.has_more(backwards);
    let distance = if backwards {
        scroll
    } else {
        i32::from(limit) - scroll
    };
    c.direction = Some(backwards);
    if more
        && distance <= i32::from(c.size.height).max(8) * 4
        && c.visible.edges.has_more(backwards)
        && !c.loading
        && c.intent.is_none()
    {
        c.intent = Some(Intent::Adjacent(backwards));
    }
    if backwards && (more || scroll < i32::from(limit)) {
        c.follow = false;
        if matches!(c.intent, Some(Intent::Refresh)) {
            c.intent = None;
        }
    } else if !backwards && !more && scroll == i32::from(limit) {
        if c.unseen && !c.loading && c.intent.is_none() {
            c.intent = Some(Intent::Refresh);
        }
        c.follow = true;
    }
}
