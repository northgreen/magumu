//! 对话语义投影只产生块，背景与内边距由每个窗口按自己的宽度排版
use super::*;
use crate::components::document::NativeBlock;
const USER_BG: Color = Color::Rgb(28, 44, 49);
const TOOL_BG: Color = Color::Rgb(27, 34, 36);

pub(super) fn build(ui: &Ui, agent: Id) -> Vec<NativeBlock> {
    let Some(agent) = ui.snapshot.agents.get(&agent) else {
        return vec![text(styled_text("Create an agent with /agent NAME ROLE"))];
    };
    let mut blocks = history(ui, agent.session);
    let latest = ui
        .snapshot
        .runs
        .values()
        .rev()
        .find(|run| run.agent == agent.id);
    if agent.current.is_some()
        && let Some(run) = latest
    {
        let label = match run.state {
            RunState::Compressing => "正在压缩上下文（最多30秒）",
            RunState::Generating => "正在生成回复",
            RunState::ExecutingTools => "正在执行工具",
            RunState::AwaitingInput => "等待用户回答 · Alt+3 收件箱",
            _ => "正在收尾",
        };
        blocks.push(text(vec![Line::styled(label, Style::default().fg(ACCENT))]));
        blocks.push(text(crate::render::markdown::ready(&run.text, true)));
    }
    for mail in ui.snapshot.mail.iter().filter(|mail| mail.to == agent.id) {
        blocks.push(text(styled_text(&format!(
            "消息 #{} 来自 agent {}：{}",
            mail.id, mail.from, mail.text
        ))));
    }
    for execution in ui
        .snapshot
        .tools
        .iter()
        .rev()
        .filter(|tool| tool.agent == agent.id)
        .take(8)
    {
        let end = execution.finished_ms.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u64::MAX as u128) as u64
        });
        let mut lines = vec![Line::styled(
            format!(
                "TOOL {} · {} · {} · {}ms",
                execution.name,
                execution.id,
                execution.state,
                end.saturating_sub(execution.started_ms)
            ),
            Style::default().fg(if execution.error.is_some() {
                Color::LightRed
            } else {
                MUTED
            }),
        )];
        if let Some(error) = &execution.error {
            lines.extend(styled_text(&error.to_string()));
        }
        if let Some(view) = ui
            .tool_views
            .get(&(execution.run, execution.id.clone()))
            .filter(|view| view.source == *execution)
        {
            if let Some(error) = &view.error {
                lines.push(Line::styled(
                    format!("展示回退：{error}"),
                    Style::default().fg(MUTED),
                ));
            }
        } else if !execution.progress.is_empty() {
            lines.extend(
                execution
                    .progress
                    .lines()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(|line| Line::raw(safe(line))),
            );
        }
        // 已完成结果在历史中有独立卡片，这里只保留运行中/尚未归档的状态
        if execution.finished_ms.is_none() {
            blocks.push(card(lines, TOOL_BG));
            if let Some(view) = ui
                .tool_views
                .get(&(execution.run, execution.id.clone()))
                .filter(|view| view.source == *execution)
                && let Some(presented) = &view.blocks
            {
                blocks.extend(presentation(presented));
            }
        }
    }
    if let Some(run) = latest {
        if let Some(error) = &run.error {
            if !run.text.is_empty() {
                blocks.push(text(styled_text(&format!("未完成的回复\n{}", run.text))));
            }
            blocks.push(text(vec![Line::styled(
                format!(
                    "执行未完成 · 任务 #{} · Run #{} · {:?}",
                    run.task, run.id, run.state
                ),
                Style::default()
                    .fg(Color::LightRed)
                    .add_modifier(Modifier::BOLD),
            )]));
            blocks.push(text(styled_text(&error.to_string())));
        } else if run.state == RunState::Completed && agent.current.is_none() {
            blocks.push(text(vec![Line::styled(
                format!("本轮执行已完成 · 任务 #{} · 可在任务视图验收", run.task),
                Style::default().fg(ACCENT),
            )]));
        }
    }
    blocks
}

fn history(ui: &Ui, session_id: Id) -> Vec<NativeBlock> {
    let Some(session) = ui.snapshot.sessions.get(&session_id) else {
        return vec![];
    };
    let mut cache = ui.history_lines.borrow_mut();
    cache.retain(|id, _| ui.snapshot.sessions.contains_key(id));
    let history = cache.entry(session_id).or_default();
    let common = history
        .messages
        .iter()
        .zip(&session.messages)
        .take_while(|(old, new)| old == new)
        .count();
    history.messages.truncate(common);
    history.ends.truncate(common);
    history
        .blocks
        .truncate(history.ends.last().copied().unwrap_or(0));
    for message in &session.messages[common..] {
        history
            .blocks
            .extend(message_blocks(ui, session_id, message));
        history.ends.push(history.blocks.len());
        history.messages.push(message.clone());
    }
    let mut blocks = history.blocks.clone();
    if !session.summaries.is_empty() {
        blocks.push(text(vec![Line::styled(
            format!(
                "Context: {} tokens · {} compression records (history preserved)",
                session.context_tokens,
                session.summaries.len()
            ),
            Style::default().fg(MUTED),
        )]));
    }
    blocks
}

fn message_blocks(ui: &Ui, session: Id, message: &next_agent::Message) -> Vec<NativeBlock> {
    let mut lines = vec![Line::styled(
        message.role.to_uppercase(),
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
    )];
    let mut blocks = Vec::new();
    let mut presented = None;
    if message.role == "tool" {
        if let Some(view) = tool_view(ui, session, message) {
            let source = &view.source;
            lines[0] = Line::styled(
                format!("TOOL {} · {} · {}", source.name, source.id, source.state),
                Style::default()
                    .fg(if source.error.is_some() {
                        Color::LightRed
                    } else {
                        ACCENT
                    })
                    .add_modifier(Modifier::BOLD),
            );
            if let Some(output) = &view.blocks {
                presented = Some(output.as_slice());
            } else {
                lines.extend(styled_text(&tool_preview(&message.content)));
            }
            if let Some(error) = &view.error {
                lines.push(Line::styled(
                    format!("展示回退：{error}"),
                    Style::default().fg(MUTED),
                ));
            }
            if let Some(error) = &source.error {
                lines.extend(styled_text(&error.to_string()));
            }
        } else {
            lines.extend(styled_text(&tool_preview(&message.content)));
        }
    } else if message.role == "user" {
        lines.extend(message.content.lines().map(|line| Line::raw(safe(line))));
    } else {
        lines.extend(
            crate::render::markdown::ready(&message.content, false)
                .iter()
                .cloned(),
        );
    }
    if let Some(finish) = &message.finish
        && let Some(error) = finish.error()
    {
        lines.extend(styled_text(&error.to_string()));
    }
    blocks.push(match message.role.as_str() {
        "user" => card(lines, USER_BG),
        "tool" => card(lines, TOOL_BG),
        _ => text(lines),
    });
    if let Some(presented) = presented {
        blocks.extend(presentation(presented));
    }
    for call in &message.calls {
        blocks.push(card(
            vec![Line::styled(
                safe(&format!("→ {} {}", call.name, call.arguments)),
                Style::default().fg(MUTED),
            )],
            TOOL_BG,
        ));
    }
    blocks.push(text(vec![Line::raw("")]));
    blocks
}
fn tool_view<'a>(
    ui: &'a Ui,
    session: Id,
    message: &next_agent::Message,
) -> Option<&'a crate::components::tool_presenters::View> {
    let id = message.call_id.as_ref()?;
    let mut candidates = ui.tool_views.values().filter(|view| {
        view.source.id == *id
            && ui
                .snapshot
                .agents
                .get(&view.source.agent)
                .is_some_and(|agent| agent.session == session)
    });
    let view = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    Some(view)
}
fn presentation(blocks: &[NativeBlock]) -> impl Iterator<Item = NativeBlock> + '_ {
    blocks.iter().cloned().map(|mut block| {
        if block.card.is_none() {
            block.card = Some((Style::default().fg(INK).bg(TOOL_BG), 1));
        }
        block
    })
}
fn text(lines: impl Into<std::sync::Arc<Vec<Line<'static>>>>) -> NativeBlock {
    NativeBlock {
        lines: lines.into(),
        card: None,
    }
}
fn card(lines: Vec<Line<'static>>, background: Color) -> NativeBlock {
    NativeBlock {
        lines: lines.into(),
        card: Some((Style::default().fg(INK).bg(background), 1)),
    }
}
