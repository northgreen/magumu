//! 只读绘制已准备的候选浮层；几何属于框架，填词与焦点更新属于输入阶段
use super::*;

/// 候选浮层贴在输入框上方，不改动对话布局或输入光标
pub(super) fn render_completion(frame: &mut Frame, ui: &Ui, rect: Rect) {
    let Some(pane) = ui.pane_ref() else {
        return;
    };
    let mut completion = pane.completion.clone();
    let candidates = completion.candidates(&pane.editor);
    if candidates.is_empty() {
        return;
    }
    if rect.height < 4 || rect.width < 4 {
        return;
    }
    // 绘制可能先于 Prepare：使用与这份候选一起重新定位后的选择，
    // 不能把新列表与上一帧 pane 中的索引混用。
    let selected = completion.selected;
    frame.render_widget(Clear, rect);
    frame.render_widget(
        panel(
            ui,
            &format!(
                " 斜杠命令 · {}/{} · ↑↓选择 · Tab/Enter填入 · Esc关闭 ",
                selected + 1,
                candidates.len()
            ),
        )
        .style(theme(ui).style("ui.surface")),
        rect,
    );
    let items = candidates
        .iter()
        .map(|command| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:<12}", command.name),
                    theme(ui).style("ui.accent"),
                ),
                Span::raw(command.description.clone()),
            ]))
        })
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol("▸ ")
            .highlight_style(theme(ui).style("ui.selected")),
        Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 3),
        &mut ListState::default()
            .with_selected((completion.active || candidates[0].edit.is_none()).then_some(selected)),
    );
    let command = &candidates[selected];
    frame.render_widget(
        Paragraph::new(format!("用法：{} {}", command.name, command.usage))
            .style(theme(ui).style("ui.muted")),
        Rect::new(rect.x + 1, rect.y + rect.height - 2, rect.width - 2, 1),
    );
}
use ratatui::{
    text::{Line, Span},
    widgets::{List, ListItem, ListState},
};

#[cfg(test)]
mod tests {
    use super::*;
    use next_agent::{Agent, Snapshot};
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn draw_before_prepare_uses_the_selection_of_the_current_candidates() {
        let mut snapshot = Snapshot::default();
        snapshot.agents.insert(
            1,
            Agent {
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
        pane.editor.insert("/task");
        assert_eq!(pane.completion.candidates(&pane.editor).len(), 2);
        pane.completion.navigate(-1, 2);
        assert_eq!(pane.completion.selected, 1);

        // 输入已变，Prepare尚未运行；旧索引仍在pane里，绘制必须只读地重定位。
        pane.editor.insert("dep");
        let mut terminal = Terminal::new(TestBackend::new(100, 10)).unwrap();
        terminal
            .draw(|frame| {
                render_completion(frame, &ui, Rect::new(0, 0, 100, 8));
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
