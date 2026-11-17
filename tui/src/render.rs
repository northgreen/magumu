use crate::state::{Tab, Ui};
mod completion;
mod panels;
use panels::{inbox, runtime, tasks};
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
            let failed = ui
                .snapshot
                .runs
                .values()
                .rev()
                .find(|r| r.agent == a.id)
                .is_some_and(|r| r.state == next_agent::RunState::Failed);
            let state = if !a.enabled {
                "OFF"
            } else if a.current.is_some() {
                "RUN"
            } else if failed {
                "FAILED"
            } else {
                "IDLE"
            };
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
            ListItem::new(safe(&text)).style(Style::default().fg(if i == ui.selected_agent {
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
    frame.render_widget(Paragraph::new(styled_text(&format!("{}\nEnter send · Alt+Enter newline · Alt+1–4 views · PgUp/PgDn scroll · Ctrl+C cancel · Ctrl+D exit",ui.message))).style(Style::default().fg(MUTED)),rows[3]);
    completion::render_completion(frame, ui, rows[2]);
    if ui.detail {
        let rect = Rect::new(
            area.width / 10,
            area.height / 8,
            area.width * 8 / 10,
            area.height * 3 / 4,
        );
        frame.render_widget(Clear, rect);
        let text = match ui.detail_kind {
            9 => crate::commands::COMMANDS
                .iter()
                .map(|command| {
                    format!(
                        "{} {} · {}",
                        command.name, command.usage, command.description
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
            6 => ui
                .snapshot
                .tools
                .iter()
                .rev()
                .find(|t| t.name == "fs.patch")
                .map(|t| {
                    let old = t.arguments["expected"].as_str().unwrap_or("");
                    let new = t.arguments["replacement"].as_str().unwrap_or("");
                    format!(
                        "{}\n--- expected\n+++ replacement\n{}\n{}",
                        t.arguments["path"],
                        old.lines()
                            .map(|l| format!("-{l}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        new.lines()
                            .map(|l| format!("+{l}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                })
                .unwrap_or_else(|| "No file patch recorded".into()),
            7 => ui
                .agent()
                .and_then(|a| ui.snapshot.sessions.get(&a.session))
                .map(|s| serde_json::to_string_pretty(&s.summaries).unwrap_or_default())
                .unwrap_or_default(),
            8 => ui
                .agent()
                .map(|a| {
                    let role = &ui.snapshot.roles[&a.role];
                    let actual = ui
                        .snapshot
                        .runs
                        .values()
                        .filter(|r| r.agent == a.id)
                        .next_back();
                    format!(
                        "Role: {}\n{}\n\nLast actual prompt and tool snapshot:\n{}\n{}",
                        role.name,
                        role.system_prompt,
                        actual.map(|r| r.prompt.as_str()).unwrap_or("No run yet"),
                        actual
                            .map(|r| serde_json::to_string_pretty(&r.requests).unwrap_or_default())
                            .unwrap_or_default()
                    )
                })
                .unwrap_or_default(),
            _ => serde_json::to_string_pretty(&ui.snapshot.tools).unwrap_or_default(),
        };
        let text = if ui.detail_kind == 9 {
            let query = ui.pane().editor.text.trim().to_lowercase();
            format!(
                "COMMAND PALETTE · type to filter, Tab completes, Enter executes\n{}",
                text.lines()
                    .filter(|line| query.is_empty() || line.to_lowercase().contains(&query))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        } else {
            text
        };
        frame.render_widget(
            Paragraph::new(styled_text(&text))
                .wrap(Wrap { trim: false })
                .scroll((ui.detail_scroll, 0))
                .block(panel(
                    " DETAILS · F5 tools · F6 diff · F7 summaries · F8 prompt · Esc close ",
                )),
            rect,
        );
    }
}
fn panel(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(safe(title))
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
                if m.role == "tool" {
                    lines.extend(styled_text(&tool_preview(&m.content)));
                } else {
                    lines.extend(styled_text(&m.content));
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
        {
            let label = match run.state {
                next_agent::RunState::Compressing => "正在压缩上下文（最多30秒）",
                next_agent::RunState::Generating => "正在生成回复",
                next_agent::RunState::ExecutingTools => "正在执行工具",
                next_agent::RunState::AwaitingInput => "等待用户回答",
                _ => "正在收尾",
            };
            lines.push(Line::styled(label, Style::default().fg(ACCENT)));
            lines.extend(styled_text(&run.text));
        }
        for mail in ui.snapshot.mail.iter().filter(|m| m.to == agent.id) {
            lines.push(Line::styled(
                safe(&format!(
                    "Message #{} from agent {}: {}",
                    mail.id, mail.from, mail.text
                )),
                Style::default().fg(Color::Yellow),
            ));
        }
        for execution in ui
            .snapshot
            .tools
            .iter()
            .rev()
            .filter(|t| t.agent == agent.id)
            .take(8)
        {
            lines.push(Line::styled(
                format!(
                    "TOOL {} · {} · {} · {}ms",
                    execution.name,
                    execution.id,
                    execution.state,
                    execution
                        .finished_ms
                        .unwrap_or_else(|| std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                            .min(u64::MAX as u128)
                            as u64)
                        .saturating_sub(execution.started_ms)
                ),
                Style::default().fg(if execution.error.is_some() {
                    Color::LightRed
                } else {
                    MUTED
                }),
            ));
            if let Some(error) = &execution.error {
                lines.push(Line::raw(error.to_string()));
            }
        }
        // Run 级失败可能发生在任何工具调用之前，必须直接出现在对话中
        if let Some(run) = ui
            .snapshot
            .runs
            .values()
            .rev()
            .find(|r| r.agent == agent.id)
            && let Some(error) = &run.error
        {
            if !run.text.is_empty() {
                lines.push(Line::styled(
                    "未完成的回复",
                    Style::default().fg(Color::Yellow),
                ));
                lines.extend(styled_text(&run.text));
            }
            lines.push(Line::styled(
                format!(
                    "执行未完成 · 任务 #{} · Run #{} · {:?}",
                    run.task, run.id, run.state
                ),
                Style::default()
                    .fg(Color::LightRed)
                    .add_modifier(Modifier::BOLD),
            ));
            lines.extend(styled_text(&error.to_string()));
        }
        if let Some(run) = ui
            .snapshot
            .runs
            .values()
            .rev()
            .find(|r| r.agent == agent.id)
            && run.state == next_agent::RunState::Completed
            && agent.current.is_none()
        {
            lines.push(Line::styled(
                format!("本轮执行已完成 · 任务 #{} · 可在任务视图验收", run.task),
                Style::default().fg(ACCENT),
            ));
        }
    } else {
        lines.push(Line::raw("Create an agent with /agent NAME implementer"));
    }
    // 必须与绘制使用同一个换行器，字符宽度除法无法模拟单词折行
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let count = paragraph.line_count(area.width.saturating_sub(2).max(1));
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
        paragraph
            .scroll((scroll, 0))
            .block(panel(" CONVERSATION · F5 tool details ")),
        area,
    );
}
fn tool_preview(content: &str) -> String {
    let parsed = serde_json::from_str::<serde_json::Value>(content).ok();
    let text = parsed
        .as_ref()
        .and_then(|v| v["result"]["content"].as_str())
        .unwrap_or(content);
    let preview = text
        .lines()
        .take(8)
        .map(|line| line.chars().take(200).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    if preview != text {
        format!("{preview}\n[工具输出已折叠 · F5 查看完整记录]")
    } else {
        preview
    }
}
fn styled_text(text: &str) -> Vec<Line<'static>> {
    let mut code = false;
    text.lines()
        .map(|line| {
            let line = line
                .chars()
                .map(|c| {
                    if c.is_control() && c != '\t' {
                        '�'
                    } else {
                        c
                    }
                })
                .collect::<String>();
            let style = if line.starts_with("```") {
                code = !code;
                Style::default().fg(MUTED)
            } else if code {
                Style::default().fg(Color::Rgb(193, 199, 155))
            } else if line.starts_with('+') {
                Style::default().fg(ACCENT)
            } else if line.starts_with('-') {
                Style::default().fg(Color::LightRed)
            } else if line.starts_with('#') {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(INK)
            };
            Line::styled(line, style)
        })
        .collect()
}
fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '�'
            } else {
                c
            }
        })
        .collect()
}
