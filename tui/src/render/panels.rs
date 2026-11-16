use super::*;
use next_agent::TaskState;

pub(super) fn tasks(frame: &mut Frame, ui: &Ui, area: Rect) {
    let items = ui
        .snapshot
        .tasks
        .values()
        .enumerate()
        .map(|(i, t)| {
            let color = match t.state {
                TaskState::Failed | TaskState::Interrupted => Color::Red,
                TaskState::AwaitingInput | TaskState::AwaitingReview => Color::Yellow,
                TaskState::Completed => ACCENT,
                _ => INK,
            };
            ListItem::new(safe(&format!(
                "{} #{} {:?}  agent {:?}  v{}\n  {}\n  acceptance: {}",
                if i == ui.selected_task { "▸" } else { " " },
                t.id,
                t.state,
                t.assigned,
                t.revision,
                t.title,
                t.acceptance
            )))
            .style(Style::default().fg(color))
        })
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(items).block(panel(
            " TASKS · ↑↓ select · a accept · p pause · r resume · x cancel ",
        )),
        area,
        &mut ListState::default().with_selected(Some(ui.selected_task)),
    );
}
pub(super) fn inbox(frame: &mut Frame, ui: &Ui, area: Rect) {
    let pending = ui
        .snapshot
        .interactions
        .values()
        .filter(|i| !i.expired && i.answer.is_none())
        .count();
    let text=ui.interaction().map(|i|format!("REQUEST {} of {} · ↑↓ select\nAgent {} · Task {} · Run {} · Lease {}\nWorkspace: {}\n\n{}\n\n/answer {} allow|deny or free-form text",ui.selected_interaction+1,pending,i.agent,i.task,i.run,i.lease,ui.snapshot.agents.get(&i.agent).map(|a|a.workspace.display().to_string()).unwrap_or_default(),serde_json::to_string_pretty(&i.kind).unwrap_or_default(),i.id)).unwrap_or_else(||"No pending requests".into());
    frame.render_widget(
        Paragraph::new(styled_text(&text))
            .wrap(Wrap { trim: false })
            .block(panel(" INBOX · y allow · n deny · /answer ID TEXT ")),
        area,
    );
}
pub(super) fn runtime(frame: &mut Frame, ui: &Ui, area: Rect) {
    let mut lines = vec![
        format!(
            "{} agents · {} tasks · {} runs",
            ui.snapshot.agents.len(),
            ui.snapshot.tasks.len(),
            ui.snapshot.runs.len()
        ),
        "Role capabilities:".into(),
    ];
    for role in ui.snapshot.roles.values() {
        lines.push(format!(
            "{} write={} exec={} manage={}\n  tools: {:?}\n  prompt: {}",
            role.name, role.write, role.execute, role.manage, role.tools, role.system_prompt
        ));
    }
    lines.extend(ui.snapshot.notices.iter().cloned());
    lines.extend(ui.snapshot.runs.values().rev().take(8).map(|r| {
        format!(
            "Run {} agent {} {:?} · input {} / output {} provider tokens · {} prepare steps",
            r.id, r.agent, r.state, r.input_tokens, r.output_tokens, r.steps
        )
    }));
    lines.push("Registered tool components:".into());
    lines.extend(
        ui.snapshot
            .components
            .iter()
            .map(|c| format!("{} {} epoch={} {:?}", c.name, c.state, c.epoch, c.blockers)),
    );
    lines.extend(ui.snapshot.catalog.iter().map(|t| {
        format!(
            "{} #{} {:?} parallel={}",
            t.name, t.generation, t.permission, t.parallel
        )
    }));
    frame.render_widget(
        Paragraph::new(styled_text(&lines.join("\n\n")))
            .wrap(Wrap { trim: false })
            .block(panel(" RUNTIME / ROLE CONTRACTS ")),
        area,
    );
}
