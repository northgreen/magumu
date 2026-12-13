//! 分页沿原滚动和语义动作入口推进，页位置保留稳定来源锚点。
use super::*;
use crate::framework::WindowId;
use crate::history_pages::Error;

/// Home/End 保持用户 Keymap 的语义动作路径。
pub(crate) fn action(ui: &mut Ui, action: &str) -> bool {
    let intent = match action {
        "ui.scroll.top" => Intent::Head,
        "ui.scroll.bottom" => Intent::Tail,
        _ => return false,
    };
    let Some(window) = ui.desktop.focused() else {
        return false;
    };
    let Some(view) = ui.desktop.window(window) else {
        return false;
    };
    if view.output_selection.mode != crate::framework::OutputMode::Browse {
        return false;
    }
    let buffer = view.buffer;
    let Some(c) = ui.history_pages.entries.get_mut(&buffer) else {
        return false;
    };
    if c.memory {
        return false;
    }
    c.intent = Some(intent);
    c.anchor = None;
    c.loading = true;
    ui.message = "正在读取历史页，保留当前画面…".into();
    true
}

/// 到达已加载片段首尾时安排来源续读，普通滚动仍由原视口处理。
pub(crate) fn scroll(ui: &mut Ui, window: WindowId, delta: i32) -> bool {
    if delta == 0 {
        return false;
    }
    let Some(view) = ui.desktop.window(window) else {
        return false;
    };
    let buffer = view.buffer;
    let at_edge = if delta < 0 {
        view.viewport.scroll == 0
    } else {
        view.viewport.scroll
            >= crate::render::scroll_limit(ui, window).unwrap_or(u16::MAX)
    };
    if !at_edge {
        return false;
    }
    let Some(c) = ui.history_pages.entries.get_mut(&buffer) else {
        return false;
    };
    if c.memory {
        return false;
    }
    if c.loading || c.intent.is_some() {
        return true;
    }
    let Some((metadata, body)) = c.active else {
        return false;
    };
    let Some(cache) = c.cache.as_ref() else {
        return false;
    };
    if let Ok(slice) = cache.slice(metadata, body) {
        c.anchor = slice.anchor(0, 0).ok();
    }
    let intent = next(c, metadata, body, delta < 0);
    match intent {
        Ok(Some(intent)) => {
            c.intent = Some(intent);
            c.loading = true;
            ui.message = "正在读取相邻历史页，保留当前画面…".into();
        }
        Ok(None) => {}
        Err(error) => {
            c.error = Some(error.to_string());
            ui.message = format!("历史翻页失败：{error}");
        }
    }
    true
}

fn next(
    c: &Controller,
    metadata: PageId,
    body: PageId,
    backwards: bool,
) -> Result<Option<Intent>, Error> {
    let cache = c.cache.as_ref().ok_or(Error::MissingPage)?;
    if backwards {
        if cache.body_position(body)?.offset() > 0 {
            return Ok(Some(Intent::Body(
                cache.previous_body_position(body)?,
                true,
            )));
        }
        if cache
            .metadata(metadata)?
            .first()
            .is_some_and(|m| m.ordinal == 0)
        {
            return Ok(None);
        }
    } else {
        if let Some(position) = cache.next_body_position(body)? {
            return Ok(Some(Intent::Body(position, false)));
        }
        if c.tail {
            return Ok(None);
        }
    }
    Ok(Some(Intent::Adjacent(backwards)))
}
