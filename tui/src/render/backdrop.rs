//! 遮罩仅衰减本帧低层单元格，源文档与布局缓存保留原色。
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

pub(super) fn dim(buffer: &mut Buffer, area: Rect, style: Style) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &mut buffer[(x, y)];
            // 终端DIM强度因实现而异；降级模式仅撤下强调，保留可读对比。
            cell.modifier.remove(Modifier::BOLD | Modifier::DIM);
            if let (Color::Rgb(r, g, b), Some(Color::Rgb(tr, tg, tb))) =
                (cell.fg, style.fg)
            {
                cell.fg = Color::Rgb(blend(r, tr), blend(g, tg), blend(b, tb));
            }
        }
    }
}

// 主题给出混合目标，固定六分之一衰减保留原前景之间的色差。
fn blend(source: u8, target: u8) -> u8 {
    ((u16::from(source) * 5 + u16::from(target)) / 6) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shading_keeps_color_relationships_glyphs_and_background() {
        let area = Rect::new(0, 0, 4, 2);
        let mut frame = Buffer::empty(area);
        frame[(1, 0)].set_symbol("文").set_style(
            Style::default()
                .fg(Color::Rgb(240, 180, 120))
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        );
        let source = frame.clone();
        dim(
            &mut frame,
            area,
            Style::default().fg(Color::Rgb(60, 60, 60)),
        );
        assert_eq!(frame[(1, 0)].symbol(), "文");
        assert_eq!(frame[(1, 0)].bg, Color::Blue);
        assert_eq!(frame[(1, 0)].fg, Color::Rgb(210, 160, 110));
        assert!(!frame[(1, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(source[(1, 0)].fg, Color::Rgb(240, 180, 120));
    }

    #[test]
    fn limited_palettes_keep_foreground_and_drop_terminal_dim() {
        let area = Rect::new(0, 0, 1, 1);
        for color in [Color::Indexed(150), Color::Red, Color::Reset] {
            let mut frame = Buffer::empty(area);
            frame[(0, 0)].set_style(
                Style::default()
                    .fg(color)
                    .add_modifier(Modifier::BOLD | Modifier::DIM),
            );
            dim(&mut frame, area, Style::default().fg(Color::DarkGray));
            assert_eq!(frame[(0, 0)].fg, color);
            assert!(
                !frame[(0, 0)]
                    .modifier
                    .intersects(Modifier::BOLD | Modifier::DIM)
            );
        }
    }
}
