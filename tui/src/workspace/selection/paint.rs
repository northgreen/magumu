//! 选区覆盖层只读取可见scene源字素，不遍历整份历史。
use super::*;

pub(crate) fn paint(
    ui: &Ui,
    window: WindowId,
    cells: &mut ratatui::buffer::Buffer,
) {
    if !valid(ui, window) {
        return;
    }
    let view = ui.desktop.window(window).unwrap();
    let selection = &view.output_selection;
    let (start, end) = selection.ordered();
    let style = ui
        .appearance
        .as_ref()
        .map(|a| {
            a.theme()
                .with_focus(ui.desktop.focused() == Some(window))
                .style("ui.selected")
                .add_modifier(ratatui::style::Modifier::REVERSED)
        })
        .unwrap_or_default();
    with_layout(ui, window, |layout, area| {
        let clip = area.intersection(cells.area);
        for y in clip.y..clip.bottom() {
            let row = view.viewport.scroll as usize + (y - area.y) as usize;
            for (point, column, width) in layout.source_cells(row) {
                let selected = if selection.mode == OutputMode::VisualLine {
                    (start.line..=end.line).contains(&point.line)
                } else {
                    start <= point && point <= end
                };
                if !selected {
                    continue;
                }
                let x = i32::from(area.x) + i32::from(column)
                    - i32::from(view.viewport.horizontal);
                for dx in 0..width {
                    let x = x + i32::from(dx);
                    if x >= i32::from(clip.x) && x < i32::from(clip.right()) {
                        cells[(x as u16, y)].set_style(style);
                    }
                }
            }
        }
    });
}
