//! 遮罩只修改本帧低层单元格，不触碰源文档、布局缓存或输入规则
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub(super) fn dim(buffer: &mut Buffer, area: Rect, style: Style) {
    let style = Style { bg: None, ..style };
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &mut buffer[(x, y)];
            cell.modifier.remove(Modifier::BOLD);
            // 主题只提供前景和dim效果；原背景及字形保留。
            cell.set_style(style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn shading_is_frame_local_and_keeps_glyphs_and_background() {
        let area = Rect::new(0, 0, 4, 2);
        let mut frame = Buffer::empty(area);
        frame[(1, 0)].set_symbol("文").set_style(
            Style::default()
                .fg(Color::White)
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        );
        let source = frame.clone();
        dim(&mut frame, area, Style::default().fg(Color::DarkGray));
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
