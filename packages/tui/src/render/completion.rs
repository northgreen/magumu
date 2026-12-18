//! 只读绘制已准备的候选浮层；几何属于框架，填词与焦点更新属于输入阶段
use super::*;

/// 候选浮层贴在输入框上方，不改动对话布局或输入光标
pub(super) fn render_completion(
    frame: &mut Frame,
    ui: &Ui,
    rect: Rect,
    window: &crate::framework::Window,
) {
    let Some(pane) = ui.pane_ref() else {
        return;
    };
    let mut completion = pane.completion.clone();
    let candidates = completion.candidates(&pane.editor);
    if candidates.is_empty() {
        return;
    }
    let options = window.options;
    let inner = window.content_rect(rect);
    if inner.height < 2 || inner.width < 1 {
        return;
    }
    // 绘制可能先于 Prepare：使用与这份候选一起重新定位后的选择，
    // 不能把新列表与上一帧 pane 中的索引混用。
    let selected = completion.selected;
    let rect = window.decoration_rect(rect);
    frame.render_widget(Clear, rect);
    let title = if options.title {
        ui.translation.fields(
            "completion-title",
            [
                ("selected", (selected + 1).to_string()),
                ("count", candidates.len().to_string()),
            ],
        )
    } else {
        String::new()
    };
    let block = if options.border {
        panel(ui, &title)
    } else {
        Block::default().style(theme(ui).style("ui.surface"))
    };
    frame.render_widget(block.style(theme(ui).style("command.surface")), rect);
    if options.title && !options.border {
        frame.render_widget(
            Paragraph::new(title),
            Rect::new(rect.x, rect.y, rect.width, 1),
        );
    }
    let name_width = candidates
        .iter()
        .map(|item| unicode_width::UnicodeWidthStr::width(item.name.as_str()))
        .max()
        .unwrap_or(0)
        .min(inner.width.saturating_sub(2) as usize / 2);
    let items =
        candidates
            .iter()
            .map(|command| {
                Row::new(vec![
                    Cell::from(candidate_line(ui, command)),
                    Cell::from(ui.translation.command_description(
                        &command.name,
                        &command.description,
                    )),
                ])
            })
            .collect::<Vec<_>>();
    frame.render_stateful_widget(
        Table::new(
            items,
            [
                ratatui::layout::Constraint::Length(name_width as u16 + 2),
                ratatui::layout::Constraint::Min(0),
            ],
        )
        .column_spacing(1)
        .style(theme(ui).style("command.surface"))
        .highlight_symbol("▸ ")
        .row_highlight_style(theme(ui).style("ui.selected")),
        Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
        &mut TableState::default().with_selected(
            (completion.active || candidates[0].edit.is_none())
                .then_some(selected),
        ),
    );
    let command = &candidates[selected];
    frame.render_widget(
        Paragraph::new(ui.translation.fields(
            "completion-usage",
            [
                ("name", command.name.clone()),
                ("usage", command.usage.clone()),
            ],
        ))
        .style(theme(ui).style("ui.muted")),
        Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
    );
}
fn candidate_line(ui: &Ui, item: &crate::commands::MenuItem) -> Line<'static> {
    let mut spans = vec![];
    let mut start = 0;
    for range in &item.matches {
        spans.push(Span::styled(
            item.name[start..range.start].to_owned(),
            theme(ui).style("ui.accent"),
        ));
        spans.push(Span::styled(
            item.name[range.clone()].to_owned(),
            theme(ui).style("ui.accent").add_modifier(
                ratatui::style::Modifier::BOLD
                    | ratatui::style::Modifier::UNDERLINED,
            ),
        ));
        start = range.end;
    }
    spans.push(Span::styled(
        item.name[start..].to_owned(),
        theme(ui).style("ui.accent"),
    ));
    Line::from(spans)
}
use ratatui::{
    text::{Line, Span},
    widgets::{Cell, Row, Table, TableState},
};

#[cfg(test)]
mod tests {
    use super::*;
    use magumu_session_api::{Agent, Snapshot};
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn draw_before_prepare_uses_the_selection_of_the_current_candidates() {
        let mut snapshot = Snapshot::default();
        snapshot.agents.insert(
            1,
            Agent {
                backend: None,
                id: 1,
                name: "test".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: ".".into(),
                session: 1,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        let mut ui = Ui::new(snapshot);
        let pane = ui.pane();
        pane.completion.catalogue = crate::commands::builtins();
        pane.completion.catalogue.retain(|command| {
            matches!(command.name.as_str(), "/task" | "/taskdep")
        });
        pane.editor.insert("/task");
        assert_eq!(pane.completion.candidates(&pane.editor).len(), 2);
        pane.completion.navigate(-1, 2);
        assert_eq!(pane.completion.selected, 1);

        // 输入已变，Prepare尚未运行；旧索引仍在pane里，绘制必须只读地重定位。
        pane.editor.insert("dep");
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
        terminal
            .draw(|frame| {
                render_completion(
                    frame,
                    &ui,
                    Rect::new(0, 0, 100, 8),
                    ui.desktop.window(ui.desktop.focused().unwrap()).unwrap(),
                );
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("1/1"), "{text}");
        assert!(text.contains("/taskdep"), "{text}");
        assert_eq!(
            ui.pane_ref().unwrap().completion.selected,
            1,
            "绘制不能顺手修改Desktop状态"
        );
    }
}
