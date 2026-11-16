use crate::state::{Tab, Ui};
use next_agent::TaskState;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
const INK: Color = Color::Rgb(218, 223, 216);
const MUTED: Color = Color::Rgb(132, 149, 145);
const ACCENT: Color = Color::Rgb(118, 215, 180);
const BG: Color = Color::Rgb(17, 25, 28);
pub fn render(frame: &mut Frame, ui: &mut Ui) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BG).fg(INK)),
        area,
    );
    if area.width < 48 || area.height < 12 {
        frame.render_widget(
            Paragraph::new(
                "next-agents\nTerminal too small — resize to at least 48 × 12\nCtrl+D to exit",
            )
            .style(Style::default().fg(ACCENT)),
            area,
        );
        return;
    }
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(5),
            Constraint::Length(2),
        ])
        .split(area);
    let active = ui
        .snapshot
        .agents
        .values()
        .filter(|a| a.current.is_some())
        .count();
    let pending = ui
        .snapshot
        .interactions
        .values()
        .filter(|i| !i.expired && i.answer.is_none())
        .count();
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " NEXT / AGENTS  ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(
                "{:?}   {active} running   {pending} requests   seq {}",
                ui.tab, ui.snapshot.sequence
            )),
        ])),
        rows[0],
    );
    let columns = Layout::horizontal([Constraint::Length(26), Constraint::Min(20)]).split(rows[1]);
    let agents = ui
        .snapshot
        .agents
        .values()
        .enumerate()
        .map(|(i, a)| {
            let unread = ui.panes.get(&a.id).map(|p| p.unread).unwrap_or(0);
            let state = if a.current.is_some() { "RUN" } else { "IDLE" };
            let text = format!(
                "{} {}  {}\n  {} · {}{}",
                if i == ui.selected_agent { "▸" } else { " " },
                a.id,
                a.name,
                a.role,
                state,
                if unread > 0 {
                    format!(" +{unread}")
                } else {
                    String::new()
                }
            );
            ListItem::new(text).style(Style::default().fg(if i == ui.selected_agent {
                ACCENT
            } else {
                MUTED
            }))
        })
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(agents).block(panel(" AGENTS · Alt ↑↓ ")),
        columns[0],
        &mut ListState::default().with_selected(Some(ui.selected_agent)),
    );
    match ui.tab {
        Tab::Agents => conversation(frame, ui, columns[1]),
        Tab::Tasks => tasks(frame, ui, columns[1]),
        Tab::Inbox => inbox(frame, ui, columns[1]),
        Tab::Components => runtime(frame, ui, columns[1]),
    }
    let focused = ui
        .agent()
        .map(|a| format!(" {} · {} · {} ", a.name, a.model, a.workspace.display()))
        .unwrap_or_else(|| " /agent NAME ROLE to create agent ".into());
    let editor = &ui.pane().editor;
    let text = editor.text.clone();
    let (col, row) = editor.position(rows[2].width.saturating_sub(2) as usize);
    let editor_scroll = row.saturating_sub(2);
    frame.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .scroll((editor_scroll as u16, 0))
            .block(panel(&focused)),
        rows[2],
    );
    frame.set_cursor_position((
        rows[2].x + 1 + (col as u16).min(rows[2].width - 3),
        rows[2].y + 1 + (row - editor_scroll) as u16,
    ));
    frame.render_widget(Paragraph::new(format!("{}\nEnter send · Alt+Enter newline · F1–F4 views · PgUp/PgDn scroll · Ctrl+C cancel · Ctrl+D exit",ui.message)).style(Style::default().fg(MUTED)),rows[3]);
    if ui.detail {
        let rect = Rect::new(
            area.width / 10,
            area.height / 8,
            area.width * 8 / 10,
            area.height * 3 / 4,
        );
        frame.render_widget(Clear, rect);
        let text = serde_json::to_string_pretty(&ui.snapshot.tools).unwrap_or_default();
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((ui.pane().scroll, 0))
                .block(panel(" TOOL DETAILS · Esc close ")),
            rect,
        );
    }
}
fn panel(title: &str) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(Style::default().fg(MUTED))
}
fn conversation(frame: &mut Frame, ui: &mut Ui, area: Rect) {
    let mut lines = Vec::new();
    if let Some(agent) = ui.agent() {
        if let Some(session) = ui.snapshot.sessions.get(&agent.session) {
            for m in &session.messages {
                lines.push(Line::styled(
                    m.role.to_uppercase().to_string(),
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                ));
                for line in m.content.lines() {
                    lines.push(Line::raw(line.to_owned()));
                }
                for call in &m.calls {
                    lines.push(Line::styled(
                        format!("  → {} {}", call.name, call.arguments),
                        Style::default().fg(MUTED),
                    ));
                }
                lines.push(Line::raw(""));
            }
            if !session.summaries.is_empty() {
                lines.push(Line::styled(
                    format!(
                        "Context: {} tokens · {} compression records (history preserved)",
                        session.context_tokens,
                        session.summaries.len()
                    ),
                    Style::default().fg(MUTED),
                ));
            }
        }
        if let Some(task) = agent.current
            && let Some(run) = ui
                .snapshot
                .tasks
                .get(&task)
                .and_then(|t| t.attempts.last())
                .and_then(|r| ui.snapshot.runs.get(r))
            && run.state == next_agent::RunState::Generating
        {
            lines.push(Line::styled("GENERATING", Style::default().fg(ACCENT)));
            lines.extend(run.text.lines().map(|s| Line::raw(s.to_owned())));
        }
        for mail in ui.snapshot.mail.iter().filter(|m| m.to == agent.id) {
            lines.push(Line::styled(
                format!(
                    "Message #{} from agent {}: {}",
                    mail.id, mail.from, mail.text
                ),
                Style::default().fg(Color::Yellow),
            ));
        }
    } else {
        lines.push(Line::raw("Create an agent with /agent NAME implementer"));
    }
    use unicode_width::UnicodeWidthStr;
    let width = area.width.saturating_sub(2).max(1) as usize;
    let count = lines
        .iter()
        .map(|line| line.to_string().width().max(1).div_ceil(width))
        .sum::<usize>();
    let max_scroll = count
        .saturating_sub(area.height.saturating_sub(2) as usize)
        .min(u16::MAX as usize) as u16;
    let pane = ui.pane();
    if pane.follow {
        pane.scroll = max_scroll;
    } else {
        pane.scroll = pane.scroll.min(max_scroll);
        if pane.scroll == max_scroll {
            pane.follow = true;
        }
    }
    let scroll = pane.scroll;
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
            .block(panel(" CONVERSATION · F5 tool details ")),
        area,
    );
}
fn tasks(frame: &mut Frame, ui: &Ui, area: Rect) {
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
            ListItem::new(format!(
                "{} #{} {:?}  agent {:?}  v{}\n  {}\n  acceptance: {}",
                if i == ui.selected_task { "▸" } else { " " },
                t.id,
                t.state,
                t.assigned,
                t.revision,
                t.title,
                t.acceptance
            ))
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
fn inbox(frame: &mut Frame, ui: &Ui, area: Rect) {
    let items = ui
        .snapshot
        .interactions
        .values()
        .filter(|i| !i.expired && i.answer.is_none())
        .enumerate()
        .map(|(n, i)| {
            ListItem::new(format!(
                "{} #{} agent {} task {}\n  {:?}\n  /answer {} allow|deny or text",
                if n == ui.selected_interaction {
                    "▸"
                } else {
                    " "
                },
                i.id,
                i.agent,
                i.task,
                i.kind,
                i.id
            ))
        })
        .collect::<Vec<_>>();
    frame.render_stateful_widget(
        List::new(items).block(panel(" INBOX · y allow · n deny · /answer ID TEXT ")),
        area,
        &mut ListState::default().with_selected(Some(ui.selected_interaction)),
    );
}
fn runtime(frame: &mut Frame, ui: &Ui, area: Rect) {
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
        Paragraph::new(lines.join("\n\n"))
            .wrap(Wrap { trim: false })
            .block(panel(" RUNTIME / ROLE CONTRACTS ")),
        area,
    );
}
