//! 小型栏位只做单元格定位，内容来自可替换Content组件；不读模型或重排历史
use super::*;
use ratatui::{buffer::Buffer, layout::Alignment, style::Style};

pub(super) fn draw(
    frame: &mut Frame,
    ui: &Ui,
    area: Rect,
    kind: BufferKind,
    lines: &[Line<'static>],
) {
    let base = theme(ui).style(if kind == BufferKind::Header {
        "ui.topbar"
    } else {
        "ui.statusbar"
    });
    fill(frame.buffer_mut(), area, base);
    for (row, line) in lines.iter().take(area.height as usize).enumerate() {
        let rect = Rect::new(area.x, area.y + row as u16, area.width, 1);
        if line.spans.len() != 3 {
            frame.render_widget(Paragraph::new(line.resolve(&theme(ui))), rect);
            continue;
        }
        let widths = line
            .spans
            .iter()
            .map(|span| {
                use unicode_width::UnicodeWidthStr;
                span.content.width().min(u16::MAX as usize) as u16
            })
            .collect::<Vec<_>>();
        // 左侧模式保留，右侧用量次之；空间不足首先隐藏中段。
        let left = widths[0].min(rect.width);
        let right = widths[2].min(rect.width.saturating_sub(left));
        draw_field(
            frame,
            ui,
            &line.spans[0],
            Rect::new(rect.x, rect.y, left, 1),
            Alignment::Left,
            base,
        );
        draw_field(
            frame,
            ui,
            &line.spans[2],
            Rect::new(rect.right() - right, rect.y, right, 1),
            Alignment::Right,
            base,
        );
        let middle = rect.width.saturating_sub(left + right);
        if middle > 2 {
            draw_field(
                frame,
                ui,
                &line.spans[1],
                Rect::new(rect.x + left, rect.y, middle, 1),
                Alignment::Center,
                base,
            );
        }
    }
}

fn draw_field(
    frame: &mut Frame,
    ui: &Ui,
    span: &crate::scene::text::Span<'_>,
    rect: Rect,
    alignment: Alignment,
    base: Style,
) {
    let style = base.patch(span.style.resolve(&theme(ui)));
    fill(frame.buffer_mut(), rect, style);
    frame.render_widget(
        Paragraph::new(span.content.as_ref())
            .style(style)
            .alignment(alignment),
        rect,
    );
}

fn fill(buffer: &mut Buffer, rect: Rect, style: Style) {
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            buffer[(x, y)].set_style(style);
        }
    }
}
