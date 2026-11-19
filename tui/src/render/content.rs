use super::*;
use crate::workspace::BufferKind;
use next_agent::{Id, RunState, TaskState};

pub(crate) struct Projection {
    pub lines: Vec<Line<'static>>,
    pub items: Vec<ContentItem>,
    pub pages: Vec<Vec<Line<'static>>>,
}
pub(crate) struct ContentItem {
    pub text: String,
    pub style: Style,
}
#[derive(Default)]
pub(crate) struct HistoryLines {
    messages: Vec<next_agent::Message>,
    ends: Vec<usize>,
    lines: Vec<Line<'static>>,
}
impl ContentItem {
    pub fn new(text: String) -> Self {
        Self {
            text,
            style: Style::default(),
        }
    }
    pub fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}
impl Projection {
    fn text(text: String) -> Self {
        Self {
            lines: styled_text(&text),
            items: vec![],
            pages: vec![],
        }
    }
}
pub(crate) fn build(ui: &Ui, kind: BufferKind, agent: Option<Id>) -> Projection {
    match kind {
        BufferKind::Conversation => Projection {
            lines: conversation(ui, agent.unwrap_or(0)),
            items: vec![],
            pages: vec![],
        },
        BufferKind::Header => {
            let running = ui
                .snapshot
                .agents
                .values()
                .filter(|a| a.current.is_some())
                .count();
            let requests = ui
                .snapshot
                .interactions
                .values()
                .filter(|i| !i.expired && i.answer.is_none())
                .count();
            let tab = ui.desktop.active_tab().and_then(|id| ui.desktop.tab(id));
            let focused = ui.desktop.focused();
            Projection::text(format!(
                "NEXT / AGENTS  {} · {running} running · {requests} requests · seq {}\nTab {} / {} · Window {} · Ctrl+W：分割/浮动/焦点/Tab",
                tab.map(|t| t.name.as_str()).unwrap_or("无Tab"),
                ui.snapshot.sequence,
                tab.map(|t| t.id.0).unwrap_or(0),
                ui.desktop.tabs().count(),
                focused.map(|w| w.0).unwrap_or(0)
            ))
        }
        BufferKind::Status => Projection::text(format!(
            "{}\n[{}] {} · {} · Enter send · Alt+1–4 views · Ctrl+W windows · Ctrl+D exit",
            ui.keymaps
                .hint(&ui.input_state)
                .unwrap_or_else(|| ui.message.clone()),
            ui.active_mode(),
            ui.input_state.pending.join(" "),
            ui.agent()
                .map(|a| format!(
                    "YOLO {} · 自动规则 {}",
                    if ui.snapshot.approval.yolo(a.id) {
                        "ON"
                    } else {
                        "OFF"
                    },
                    ui.snapshot.approval.rule_count(a.id)
                ))
                .unwrap_or_else(|| "无agent".into())
        )),
        BufferKind::Agents => {
            let items = ui
                .snapshot
                .agents
                .values()
                .map(|a| {
                    let failed = ui
                        .snapshot
                        .runs
                        .values()
                        .rev()
                        .find(|r| r.agent == a.id)
                        .is_some_and(|r| r.state == RunState::Failed);
                    let state = if !a.enabled {
                        "OFF"
                    } else if a.current.is_some() {
                        "RUN"
                    } else if failed {
                        "FAILED"
                    } else {
                        "IDLE"
                    };
                    let unread = ui.unread(a.id);
                    ContentItem::new(safe(&format!(
                        "{} {}\n{} · {}{}",
                        a.id,
                        a.name,
                        a.role,
                        state,
                        if unread > 0 {
                            format!(" +{unread}")
                        } else {
                            String::new()
                        }
                    )))
                    .style(Style::default().fg(if failed {
                        Color::LightRed
                    } else {
                        INK
                    }))
                })
                .collect();
            Projection {
                lines: vec![],
                items,
                pages: vec![],
            }
        }
        BufferKind::Tasks => {
            let items = ui
                .snapshot
                .tasks
                .values()
                .map(|t| {
                    let color = match t.state {
                        TaskState::Failed | TaskState::Interrupted => Color::LightRed,
                        TaskState::AwaitingInput | TaskState::AwaitingReview => Color::Yellow,
                        TaskState::Completed => ACCENT,
                        _ => INK,
                    };
                    ContentItem::new(safe(&format!(
                        "#{} {:?} · agent {:?} · v{}\n{}\n验收：{}",
                        t.id, t.state, t.assigned, t.revision, t.title, t.acceptance
                    )))
                    .style(Style::default().fg(color))
                })
                .collect();
            Projection {
                lines: vec![],
                items,
                pages: vec![],
            }
        }
        BufferKind::Inbox => {
            let pending = ui
                .snapshot
                .interactions
                .values()
                .filter(|i| !i.expired && i.answer.is_none())
                .collect::<Vec<_>>();
            let pages=pending.iter().enumerate().map(|(index,i)|styled_text(&format!("REQUEST {} of {} · ↑↓ select\nAgent {} · Task {} · Run {} · Lease {}\nWorkspace: {}\n\n{}\n\ny允许 / n拒绝 · /answer {} allow|deny|回答文本",index+1,pending.len(),i.agent,i.task,i.run,i.lease,ui.snapshot.agents.get(&i.agent).map(|a|a.workspace.display().to_string()).unwrap_or_default(),serde_json::to_string_pretty(&i.kind).unwrap_or_default(),i.id))).collect();
            Projection {
                lines: styled_text("No pending requests"),
                items: vec![],
                pages,
            }
        }
        BufferKind::Runtime => {
            let mut text = format!(
                "{} agents · {} tasks · {} runs\n\nRole capabilities:\n",
                ui.snapshot.agents.len(),
                ui.snapshot.tasks.len(),
                ui.snapshot.runs.len()
            );
            for role in ui.snapshot.roles.values() {
                text.push_str(&format!(
                    "\n{} write={} exec={} manage={}\n工具：{:?}\n提示词：{}\n",
                    role.name,
                    role.write,
                    role.execute,
                    role.manage,
                    role.tools,
                    role.system_prompt
                ));
            }
            for notice in &ui.snapshot.notices {
                text.push_str(&format!("\n{notice}"));
            }
            for tool in &ui.snapshot.catalog {
                text.push_str(&format!(
                    "\n{} #{} {:?} parallel={}",
                    tool.name, tool.generation, tool.permission, tool.parallel
                ));
            }
            for c in &ui.snapshot.components {
                text.push_str(&format!(
                    "\n{} {} {} epoch={} parent={} retired={} receipts={}\n导出：{:?}\n需要：{:?}\n依赖：{:?}\n阻塞：{:?}{}{}",
                    c.id,c.name,c.state,c.epoch,c.parent.as_deref().unwrap_or("根"),c.retired,c.pending_effects,c.provides,c.requires,c.dependencies,c.blockers,c.failed_effect.as_ref().map(|effect|format!("\n清理失败：{effect}")).unwrap_or_default(),c.error.as_ref().map(|error|format!("\n错误：{error}")).unwrap_or_default()
                ));
            }
            Projection::text(text)
        }
        BufferKind::Tools => Projection::text(
            serde_json::to_string_pretty(
                &ui.snapshot
                    .tools
                    .iter()
                    .filter(|t| agent == Some(t.agent))
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_default(),
        ),
        BufferKind::Diff => Projection::text(
            ui.snapshot
                .tools
                .iter()
                .rev()
                .find(|t| t.name == "fs.patch" && Some(t.agent) == agent)
                .map(|t| {
                    format!(
                        "{}\n--- expected\n+++ replacement\n{}\n{}",
                        t.arguments["path"],
                        t.arguments["expected"]
                            .as_str()
                            .unwrap_or("")
                            .lines()
                            .map(|l| format!("-{l}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        t.arguments["replacement"]
                            .as_str()
                            .unwrap_or("")
                            .lines()
                            .map(|l| format!("+{l}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                })
                .unwrap_or_else(|| "No file patch recorded".into()),
        ),
        BufferKind::Summary => Projection::text(
            agent
                .and_then(|id| ui.snapshot.agents.get(&id))
                .and_then(|a| ui.snapshot.sessions.get(&a.session))
                .map(|s| serde_json::to_string_pretty(&s.summaries).unwrap_or_default())
                .unwrap_or_default(),
        ),
        BufferKind::Prompt => Projection::text(
            agent
                .and_then(|id| ui.snapshot.agents.get(&id))
                .map(|a| {
                    let role = ui.snapshot.roles.get(&a.role);
                    let actual = ui
                        .snapshot
                        .runs
                        .values()
                        .filter(|r| r.agent == a.id)
                        .next_back();
                    format!(
                        "Role: {}\n{}\n\n实际请求快照：\n{}",
                        a.role,
                        role.map(|r| r.system_prompt.as_str())
                            .unwrap_or("角色不可用"),
                        actual
                            .map(|r| serde_json::to_string_pretty(&r.requests).unwrap_or_default())
                            .unwrap_or_else(|| "No run yet".into())
                    )
                })
                .unwrap_or_default(),
        ),
        BufferKind::Buffers => {
            let mut text = "BUFFERS · /buffer ID 切换当前窗口内容\n".to_owned();
            for b in ui.desktop.buffers() {
                let count = ui.desktop.windows().filter(|w| w.buffer == b.id).count();
                text.push_str(&format!(
                    "\nB{} · {:?} · {}个视图 · {}",
                    b.id.0, b.content.kind, count, b.title
                ));
            }
            text.push_str("\n\nWINDOWS · /window ID 切换焦点\n");
            for w in ui.desktop.windows() {
                text.push_str(&format!(
                    "\nW{} · T{} · B{} · {:?}",
                    w.id.0, w.tab.0, w.buffer.0, w.mode
                ));
            }
            Projection::text(text)
        }
        _ => Projection::text(String::new()),
    }
}
fn conversation(ui: &Ui, agent: Id) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let Some(agent) = ui.snapshot.agents.get(&agent) else {
        return styled_text("Create an agent with /agent NAME ROLE");
    };
    if let Some(session) = ui.snapshot.sessions.get(&agent.session) {
        let mut cache = ui.history_lines.borrow_mut();
        cache.retain(|id, _| ui.snapshot.sessions.contains_key(id));
        let history = cache.entry(agent.session).or_default();
        let common = history
            .messages
            .iter()
            .zip(&session.messages)
            .take_while(|(old, new)| old == new)
            .count();
        history.messages.truncate(common);
        history.ends.truncate(common);
        history
            .lines
            .truncate(history.ends.last().copied().unwrap_or(0));
        for message in &session.messages[common..] {
            let lines = &mut history.lines;
            lines.push(Line::styled(
                message.role.to_uppercase(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ));
            lines.extend(styled_text(&if message.role == "tool" {
                tool_preview(&message.content)
            } else {
                message.content.clone()
            }));
            for call in &message.calls {
                lines.push(Line::styled(
                    safe(&format!("→ {} {}", call.name, call.arguments)),
                    Style::default().fg(MUTED),
                ));
            }
            lines.push(Line::raw(""));
            if let Some(finish) = &message.finish
                && let Some(error) = finish.error()
            {
                lines.extend(styled_text(&error.to_string()));
            }
            history.ends.push(history.lines.len());
            history.messages.push(message.clone());
        }
        lines.extend(history.lines.iter().cloned());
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
    let latest = ui
        .snapshot
        .runs
        .values()
        .rev()
        .find(|r| r.agent == agent.id);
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
        lines.push(Line::styled(label, Style::default().fg(ACCENT)));
        lines.extend(styled_text(&run.text));
    }
    for mail in ui.snapshot.mail.iter().filter(|m| m.to == agent.id) {
        lines.extend(styled_text(&format!(
            "消息 #{} 来自 agent {}：{}",
            mail.id, mail.from, mail.text
        )));
    }
    for execution in ui
        .snapshot
        .tools
        .iter()
        .rev()
        .filter(|t| t.agent == agent.id)
        .take(8)
    {
        let end = execution.finished_ms.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u64::MAX as u128) as u64
        });
        lines.push(Line::styled(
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
        ));
        if let Some(error) = &execution.error {
            lines.extend(styled_text(&error.to_string()));
        }
    }
    if let Some(run) = latest {
        if let Some(error) = &run.error {
            if !run.text.is_empty() {
                lines.extend(styled_text(&format!("未完成的回复\n{}", run.text)));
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
        } else if run.state == RunState::Completed && agent.current.is_none() {
            lines.push(Line::styled(
                format!("本轮执行已完成 · 任务 #{} · 可在任务视图验收", run.task),
                Style::default().fg(ACCENT),
            ));
        }
    }
    lines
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
