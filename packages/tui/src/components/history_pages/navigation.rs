//! Route history navigation through the conversation's existing scroll actions.
use super::*;
use crate::framework::WindowId;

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
    controller.loading = true;
    true
}

pub(crate) fn scroll(ui: &mut Ui, window: WindowId, delta: i32) -> bool {
    let Some(window_view) = ui.desktop.window(window) else {
        return false;
    };
    let buffer = window_view.buffer;
    let backwards = delta < 0;
    let scroll = window_view.viewport.scroll;
    let at_edge = if backwards {
        scroll == 0
    } else {
        crate::render::scroll_limit(ui, window).is_some_and(|max| scroll >= max)
    };
    let Some(controller) = ui.history_pages.entries.get_mut(&buffer) else {
        return false;
    };
    if delta == 0 || controller.memory {
        return false;
    }
    if controller.loading || controller.intent.is_some() {
        return true;
    }
    if backwards && (scroll > 0 || controller.visible.older) {
        controller.follow = false;
    }
    if !at_edge {
        return false;
    }
    let more = if backwards {
        controller.visible.older
    } else {
        controller.visible.newer
    };
    if more {
        controller.intent = Some(Intent::Adjacent(backwards));
    } else if !backwards && !controller.follow {
        controller.intent = Some(Intent::Tail);
    } else {
        return false;
    }
    controller.loading = true;
    ui.message = "正在读取相邻历史页，保留当前画面…".into();
    true
}
