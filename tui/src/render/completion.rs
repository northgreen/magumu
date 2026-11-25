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
    let selected = pane.completion.selected;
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
        &mut ListState::default().with_selected(
            (pane.completion.active || candidates[0].edit.is_none()).then_some(selected),
        ),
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
