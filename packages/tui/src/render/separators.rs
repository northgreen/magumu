//! 共享分割线按相邻连接合并；端点与T形/十字交叉使用同一单元格拓扑
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::collections::BTreeSet;

pub(super) fn draw(buffer: &mut Buffer, lines: &[Rect], style: Style) {
    let mut cells = BTreeSet::new();
    for line in lines {
        for y in line.y..line.bottom() {
            for x in line.x..line.right() {
                if buffer.area.contains((x, y).into()) {
                    cells.insert((x, y));
                }
            }
        }
    }
    for &(x, y) in &cells {
        let left = x.checked_sub(1).is_some_and(|x| cells.contains(&(x, y)));
        let right = cells.contains(&(x.saturating_add(1), y));
        let up = y.checked_sub(1).is_some_and(|y| cells.contains(&(x, y)));
        let down = cells.contains(&(x, y.saturating_add(1)));
        let glyph = match (left, right, up, down) {
            (true, true, true, true) => "┼",
            (true, true, true, false) => "┴",
            (true, true, false, true) => "┬",
            (true, false, true, true) => "┤",
            (false, true, true, true) => "├",
            (_, _, true, _) | (_, _, _, true) => "│",
            _ => "─",
        };
        buffer[(x, y)].set_symbol(glyph).set_style(style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_split_endpoints_join_at_crossing() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 9, 9));
        draw(
            &mut buffer,
            &[
                Rect::new(4, 0, 1, 9),
                Rect::new(0, 4, 4, 1),
                Rect::new(5, 4, 4, 1),
            ],
            Style::default(),
        );
        assert_eq!(buffer[(4, 4)].symbol(), "┼");
        assert_eq!(buffer[(2, 4)].symbol(), "─");
        assert_eq!(buffer[(4, 2)].symbol(), "│");
    }
}
