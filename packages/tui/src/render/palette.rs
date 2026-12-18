//! Action面板顶部单行输入框和下方候选，输入由command_panel管理。
use super::*;
use ratatui::{
    layout::{Constraint, Layout, Margin},
    text::{Line, Span},
    widgets::{List, ListItem, ListState},
};

/// 输入框固定为一行正文加上下边框，剩余高度交给候选。
fn columns(area: Rect) -> (Rect, Rect) {
    let rows = Layout::vertical([Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    (rows[0], rows[1])
}

pub(super) fn draw(frame: &mut Frame, ui: &Ui, id: WindowId, area: Rect) {
    let window = ui.desktop.window(id).unwrap();
    let query = &ui.desktop.buffer(window.buffer).unwrap().content.query;
    frame.render_widget(
        Block::default().style(theme(ui).style("command.surface")),
        window.decoration_rect(area),
    );
    let content = if window.has_tab_bar() {
        window.content_rect(area)
    } else {
        area
    };
    let (input, choices) = columns(content);
    draw_input(frame, ui, query, input);
    draw_choices(
        frame,
        ui,
        query,
        window.viewport.selection,
        choices.inner(Margin::new(1, 1)),
    );
}

fn draw_input(frame: &mut Frame, ui: &Ui, query: &str, area: Rect) {
    let border = Block::bordered().style(theme(ui).style("command.input"));
    let inner = border.inner(area);
    frame.render_widget(border, area);
    let area = inner;
    if area.is_empty() {
        return;
    }
    // 查询为追加式编辑器，光标始终位于当前输入末尾。
    let text = format!("❯ {query}");
    let width = unicode_width::UnicodeWidthStr::width(text.as_str());
    let scroll = width.saturating_sub(area.width.saturating_sub(1) as usize);
    frame.render_widget(
        Paragraph::new(text)
            .style(theme(ui).style("command.input"))
            .scroll((0, scroll.min(u16::MAX as usize) as u16)),
        area,
    );
    frame.set_cursor_position((
        area.x + (width - scroll).min(area.width as usize - 1) as u16,
        area.y,
    ));
}

fn draw_choices(
    frame: &mut Frame,
    ui: &Ui,
    query: &str,
    selected: usize,
    area: Rect,
) {
    let items = crate::command_panel::candidates(ui, query)
        .into_iter()
        .map(|action| action_item(ui, action, area.height))
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(items)
            .style(theme(ui).style("command.surface"))
            .highlight_symbol("▸ ")
            .highlight_style(theme(ui).style("ui.selected")),
        area,
        &mut ListState::default().with_selected(Some(selected)),
    );
}

fn action_item(
    ui: &Ui,
    action: crate::components::action_registry::Descriptor,
    height: u16,
) -> ListItem<'static> {
    let theme = theme(ui);
    let mut lines = vec![
        Line::from(Span::styled(
            format!("{} · {}", action.name, action.id),
            theme.style("ui.accent"),
        )),
        Line::from(Span::styled(action.description, theme.style("ui.muted"))),
        Line::from(Span::styled(
            format!(
                "参数：{} · Tab补全 · :: JSON参数",
                crate::command_panel::parameters_label(&action.parameters)
            ),
            theme.style("ui.muted"),
        )),
    ];
    // 小型浮窗仍显示完整的一行候选，保持方向键选择的可见反馈。
    lines.truncate(usize::from(height).clamp(1, 3));
    ListItem::new(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn panel_keeps_single_line_input_above_candidates_with_theme_colors() {
        let mut ui = Ui::new(Default::default());
        let id = ui.open_detail(BufferKind::Palette, true).unwrap();
        let buffer = ui.desktop.window(id).unwrap().buffer;
        ui.desktop.buffer_mut(buffer).unwrap().content.query = "ui.quit".into();
        for width in [48, 100] {
            let mut terminal = ratatui::Terminal::new(
                ratatui::backend::TestBackend::new(width, 12),
            )
            .unwrap();
            let area = Rect::new(0, 0, width, 12);
            terminal.draw(|frame| draw(frame, &ui, id, area)).unwrap();
            let (input, choices) = columns(area);
            let cells = terminal.backend().buffer();
            assert_eq!(input.height, 3);
            assert_eq!(input.width, width);
            assert_eq!(choices.y, input.bottom());
            assert_eq!(cells[(input.x, input.y)].symbol(), "┌");
            assert_eq!(
                cells[(input.right() - 1, input.bottom() - 1)].symbol(),
                "┘"
            );
            let input = input.inner(Margin::new(1, 1));
            assert_eq!(cells[(input.x, input.y)].symbol(), "❯");
            assert_eq!(
                cells[(input.x, input.y)].bg,
                theme(&ui).style("command.input").bg.unwrap()
            );
            assert_eq!(
                cells[(0, 3)].bg,
                theme(&ui).style("command.surface").bg.unwrap()
            );
            assert_ne!(
                cells[(0, 3)].bg,
                theme(&ui).style("ui.surface").bg.unwrap()
            );
            assert!(choices.intersection(input).is_empty());
            assert_eq!(ui.desktop.focused(), Some(id));
            assert_eq!(
                ui.desktop.buffer(buffer).unwrap().content.query,
                "ui.quit"
            );
        }
    }

    #[test]
    fn narrow_half_height_popup_keeps_selected_candidate_visible() {
        let mut ui = Ui::new(Default::default());
        let id = ui.open_detail(BufferKind::Palette, true).unwrap();
        let area = Rect::new(0, 0, 48, 12);
        let popup = ui
            .desktop
            .arrange(area)
            .into_iter()
            .find(|place| place.window == id)
            .unwrap()
            .area;
        let candidates = crate::command_panel::candidates(&ui, "");
        assert!(candidates.len() >= 2);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(48, 12))
                .unwrap();
        for selection in [0, 1, 0] {
            ui.desktop.viewport_mut(id).unwrap().selection = selection;
            terminal.draw(|frame| draw(frame, &ui, id, popup)).unwrap();
            let output = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            let compact = output.replace(' ', "");
            let name = candidates[selection].name.replace(' ', "");
            let prefix: String = name.chars().take(4).collect();
            assert!(
                compact.contains(&format!("▸{prefix}")),
                "所选候选须在实际窄浮窗可见：{output}"
            );
        }
    }

    proptest! {
        #[test]
        fn columns_remain_disjoint(width in 1u16..200, height in 1u16..60) {
            let area = Rect::new(0, 0, width, height);
            let (input, choices) = columns(area);
            prop_assert_eq!(input.intersection(choices).area(), 0);
            prop_assert_eq!(input.height, height.min(3));
            prop_assert_eq!(input.width, width);
            prop_assert_eq!(choices.y, input.bottom());
            prop_assert!(area.contains(input.as_position()));
            prop_assert!(choices.right() <= area.right());
            prop_assert!(choices.bottom() <= area.bottom());
        }
    }
}
