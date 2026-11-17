use super::*;

/// 候选浮层贴在输入框上方，不改动对话布局或输入光标
pub(super) fn render_completion(frame: &mut Frame, ui: &mut Ui, input: Rect) {
    if ui.detail {
        return;
    }
    let pane = ui.pane();
    let candidates = pane.completion.candidates(&pane.editor);
    if candidates.is_empty() {
        return;
    }
    let height = (candidates.len() as u16 + 3).min(9).min(input.y);
    if height < 4 {
        return;
    }
    let selected = pane.completion.selected;
    let rect = Rect::new(input.x, input.y - height, input.width, height);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        panel(&format!(
            " 斜杠命令 · {}/{} · ↑↓选择 · Tab/Enter填入 · Esc关闭 ",
            selected + 1,
            candidates.len()
        ))
        .style(Style::default().bg(BG)),
        rect,
    );
    let items = candidates
        .iter()
        .map(|command| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<12}", command.name), Style::default().fg(ACCENT)),
                Span::raw(command.description),
            ]))
        })
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(items).highlight_symbol("▸ ").highlight_style(
            Style::default()
                .bg(Color::Rgb(34, 58, 56))
                .add_modifier(Modifier::BOLD),
        ),
        Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 3),
        &mut ListState::default().with_selected(Some(selected)),
    );
    let command = candidates[selected];
    frame.render_widget(
        Paragraph::new(format!("用法：{} {}", command.name, command.usage))
            .style(Style::default().fg(MUTED)),
        Rect::new(rect.x + 1, rect.y + rect.height - 2, rect.width - 2, 1),
    );
}
