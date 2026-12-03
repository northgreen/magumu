//! 将准备好的附件框裁剪到窗口；遮罩层下保持文字描述，绝不穿透浮窗。
use crate::{framework::Backdrop, state::Ui};
use magumu_orchestration::ImageRef;
use ratatui::layout::Rect;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placement {
    pub image: ImageRef,
    pub area: Rect,
}

/// 草稿文字与附件图形共享这一个几何分区，最少保留两行编辑区。
pub(crate) fn editor_text(inner: Rect, has_images: bool) -> Rect {
    let rows = if has_images {
        super::PREVIEW_ROWS.min(inner.height.saturating_sub(2))
    } else {
        0
    };
    Rect::new(inner.x, inner.y, inner.width, inner.height - rows)
}

/// 仅接受完整可见预览；部分滚出时保留占位，防止协议越界写其他窗口。
pub(crate) fn visible(ui: &Ui, area: Rect) -> Vec<Placement> {
    if area.width < 48 || area.height < 12 {
        return Vec::new();
    }
    let windows = ui.desktop.arrange(area);
    let dim = windows.iter().rposition(|place| {
        ui.desktop
            .window(place.window)
            .is_some_and(|window| window.options.backdrop == Backdrop::Dim)
    });
    let mut output = Vec::new();
    for (index, place) in windows.iter().enumerate() {
        if dim.is_some_and(|dim| index < dim) {
            continue;
        }
        let Some(window) = ui.desktop.window(place.window) else {
            continue;
        };
        let Some(buffer) = ui.desktop.buffer(window.buffer) else {
            continue;
        };
        let inner = window.content_rect(place.area);
        let mut images = Vec::new();
        if let Some(pane) = &buffer.content.pane {
            let count = pane.attachments.len().min(8) as u16;
            let width = inner.width / count.max(1);
            let height =
                super::PREVIEW_ROWS.min(inner.height.saturating_sub(2));
            if height == 0 {
                continue;
            }
            for (i, image) in pane.attachments.iter().take(8).enumerate() {
                images.push(Placement {
                    image: image.clone(),
                    area: Rect::new(
                        inner.x + width * i as u16,
                        inner.bottom() - height,
                        width,
                        height,
                    ),
                });
            }
        } else {
            let wraps = ui.wrap_cache.borrow();
            let blocks = ui.block_layouts.borrow();
            let Some(wrap) = wraps.get(&(
                window.buffer,
                inner.width.max(1),
                window.viewport.selection,
            )) else {
                continue;
            };
            let Some(block) = blocks.get(&(window.buffer, inner.width.max(1)))
            else {
                continue;
            };
            if !block.current(buffer.revision) || !wrap.current(buffer.revision)
            {
                continue;
            }
            for image in block.images() {
                let row = wrap.screen_line(image.row);
                let scroll = usize::from(window.viewport.scroll);
                if row < scroll
                    || row + usize::from(super::PREVIEW_ROWS)
                        > scroll + usize::from(inner.height)
                {
                    continue;
                }
                if window.viewport.horizontal > 0 {
                    continue;
                }
                images.push(Placement {
                    image: image.image.clone(),
                    area: Rect::new(
                        inner.x + image.x,
                        inner.y + (row - scroll) as u16,
                        image.width,
                        super::PREVIEW_ROWS,
                    ),
                });
            }
        }
        output.extend(images.into_iter().filter(|image| {
            !image.area.is_empty()
                && inner.intersection(image.area) == image.area
                && !windows[index + 1..].iter().any(|upper| {
                    !image.area.intersection(upper.area).is_empty()
                })
        }));
    }
    output
}

#[cfg(test)]
mod tests;
