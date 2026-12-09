//! 遮罩仅衰减本帧低层单元格，源文档与布局缓存保留原色。
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

pub(super) fn dim(buffer: &mut Buffer, area: Rect, style: Style) {
    let foreground = rgb(style.fg.unwrap_or(Color::Gray), (192, 192, 192));
    let background = rgb(style.bg.unwrap_or(Color::Black), (0, 0, 0));
    let area = area.intersection(buffer.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &mut buffer[(x, y)];
            cell.modifier.remove(Modifier::BOLD | Modifier::DIM);
            if style.fg.is_none() && style.bg.is_none() {
                cell.modifier.insert(Modifier::DIM);
                continue;
            }
            cell.fg = shade(cell.fg, foreground);
            cell.bg = shade(cell.bg, background);
            cell.underline_color = shade(cell.underline_color, foreground);
        }
    }
}

// 固定60%黑色遮罩，同时保留文字和原有色相；默认色取当前主题近似。
fn shade(color: Color, fallback: (u8, u8, u8)) -> Color {
    let (r, g, b) = rgb(color, fallback);
    let channel = |value| (u16::from(value) * 2 / 5) as u8;
    Color::Rgb(channel(r), channel(g), channel(b))
}

fn rgb(color: Color, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    match color {
        Color::Reset => fallback,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => xterm(index),
        Color::Black => xterm(0),
        Color::Red => xterm(1),
        Color::Green => xterm(2),
        Color::Yellow => xterm(3),
        Color::Blue => xterm(4),
        Color::Magenta => xterm(5),
        Color::Cyan => xterm(6),
        Color::Gray => xterm(7),
        Color::DarkGray => xterm(8),
        Color::LightRed => xterm(9),
        Color::LightGreen => xterm(10),
        Color::LightYellow => xterm(11),
        Color::LightBlue => xterm(12),
        Color::LightMagenta => xterm(13),
        Color::LightCyan => xterm(14),
        Color::White => xterm(15),
    }
}

// ANSI基础色使用标准近似；终端自定义色表无法从Frame读取。
fn xterm(index: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    if index < 16 {
        return BASE[usize::from(index)];
    }
    if index >= 232 {
        let gray = 8 + (index - 232) * 10;
        return (gray, gray, gray);
    }
    let level = [0, 95, 135, 175, 215, 255];
    let index = usize::from(index - 16);
    (level[index / 36], level[index / 6 % 6], level[index % 6])
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn colors() -> impl Strategy<Value = Color> {
        prop_oneof![
            any::<(u8, u8, u8)>().prop_map(|(r, g, b)| Color::Rgb(r, g, b)),
            any::<u8>().prop_map(Color::Indexed),
            (0u8..16).prop_map(|index| [
                Color::Black,
                Color::Red,
                Color::Green,
                Color::Yellow,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::Gray,
                Color::DarkGray,
                Color::LightRed,
                Color::LightGreen,
                Color::LightYellow,
                Color::LightBlue,
                Color::LightMagenta,
                Color::LightCyan,
                Color::White,
            ][usize::from(index)]),
            Just(Color::Reset),
        ]
    }

    proptest! {
        #[test]
        fn shading_keeps_glyphs_and_darkens_both_colors(
            fg in colors(), bg in colors(), glyph in "[a-z文界]",
            fallback in any::<(u8, u8, u8)>(),
        ) {
            let area = Rect::new(0, 0, 2, 1);
            let mut frame = Buffer::empty(area);
            frame[(0, 0)].set_symbol(&glyph).set_style(
                Style::default().fg(fg).bg(bg).add_modifier(
                    Modifier::BOLD | Modifier::DIM | Modifier::ITALIC,
                ),
            );
            let original = frame.clone();
            let (r, g, b) = fallback;
            let style = Style::default()
                .fg(Color::Rgb(r, g, b)).bg(Color::Rgb(r, g, b));
            dim(&mut frame, area, style);
            prop_assert_eq!(frame[(0, 0)].symbol(), glyph);
            for (source, shaded) in [
                (fg, frame[(0, 0)].fg), (bg, frame[(0, 0)].bg),
            ] {
                let source = rgb(source, fallback);
                let shaded = rgb(shaded, fallback);
                for (before, after) in [
                    (source.0, shaded.0), (source.1, shaded.1),
                    (source.2, shaded.2),
                ] {
                    prop_assert_eq!(u16::from(after), u16::from(before) * 2 / 5);
                }
            }
            prop_assert!(frame[(0, 0)].modifier.contains(Modifier::ITALIC));
            prop_assert!(!frame[(0, 0)].modifier.intersects(
                Modifier::BOLD | Modifier::DIM,
            ));
            // 新帧从原色重绘，重复开关模态保持同一结果。
            let shaded = frame.clone();
            frame.clone_from(&original);
            prop_assert_eq!(&frame, &original);
            dim(&mut frame, area, style);
            prop_assert_eq!(frame, shaded);
            prop_assert_eq!(original[(0, 0)].fg, fg);
            prop_assert_eq!(original[(0, 0)].bg, bg);
        }

        #[test]
        fn floating_content_drawn_after_shading_retains_its_style(
            fg in colors(), bg in colors(), glyph in "[a-z文界]",
        ) {
            let area = Rect::new(0, 0, 2, 2);
            let mut frame = Buffer::empty(area);
            dim(&mut frame, area, Style::default().fg(Color::Gray));
            let panel_style = Style::default().fg(fg).bg(bg);
            frame[(1, 1)].set_symbol(&glyph).set_style(panel_style);
            prop_assert_eq!(frame[(1, 1)].symbol(), glyph);
            prop_assert_eq!(frame[(1, 1)].fg, fg);
            prop_assert_eq!(frame[(1, 1)].bg, bg);
        }
    }
}
