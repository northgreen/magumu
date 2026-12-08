//! Render only parsed cells. OSC/clipboard/device sequences never reach host stdout.
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
};
pub(crate) fn draw(
    frame: &mut Frame,
    ui: &crate::Ui,
    id: crate::framework::WindowId,
    area: Rect,
) {
    let window = ui.desktop.window(id).unwrap();
    let Some(screen) = ui.embedded_terminal.screens.get(&window.buffer) else {
        return;
    };
    let mut screen = screen.clone();
    screen.set_scrollback(window.viewport.scroll as usize);
    let (rows, cols) = screen.size();
    for y in 0..area.height.min(rows) {
        for x in 0..area.width.min(cols) {
            let Some(source) = screen.cell(y, x) else {
                continue;
            };
            if source.is_wide_continuation() {
                continue;
            }
            let mut style = Style::default()
                .fg(color(source.fgcolor()))
                .bg(color(source.bgcolor()));
            for (enabled, modifier) in [
                (source.bold(), Modifier::BOLD),
                (source.italic(), Modifier::ITALIC),
                (source.underline(), Modifier::UNDERLINED),
                (source.inverse(), Modifier::REVERSED),
            ] {
                if enabled {
                    style = style.add_modifier(modifier);
                }
            }
            let cell = &mut frame.buffer_mut()[(area.x + x, area.y + y)];
            let text = source.contents();
            cell.set_symbol(if text.is_empty() { " " } else { text })
                .set_style(style);
            if source.is_wide() && x + 1 < area.width {
                frame.buffer_mut()[(area.x + x + 1, area.y + y)]
                    .set_symbol(" ")
                    .set_style(style);
            }
        }
    }
    if ui.desktop.focused() == Some(id)
        && ui.embedded_terminal.capture
        && window.viewport.scroll == 0
        && !screen.hide_cursor()
    {
        let (y, x) = screen.cursor_position();
        if x < area.width && y < area.height {
            frame.set_cursor_position((area.x + x, area.y + y));
        }
    }
}
fn color(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(n) => Color::Indexed(n),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}
