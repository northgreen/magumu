//! 业务快照到拥有型语义投影；历史与工具派生缓存不替代Journal原文
//!
//! 只为可见Buffer构造内容，同一帧共享同一投影；窗口宽度与实际颜色留给布局和paint
use super::*;
use crate::scene::text::{Line, Style};
use ratatui::style::Modifier;
const INK: &str = "ui.text";
const ACCENT: &str = "ui.accent";
const MUTED: &str = "ui.muted";
use crate::workspace::BufferKind;
use next_agent::{Id, RunState, TaskState};
mod conversation;
mod tool_details;
mod tool_preview;

/// 显式摘要详情同时展示物化代次与回收状态，不把Applied字节误称净省token。
fn context_summary(session: &next_agent::Session) -> String {
    let stats = &session.recovery.stats;
    let mut output = format!(
        "待回收 {} 字节 · 已应用 {} 字节 · 投影修订 {}\n",
        stats.pending_tokens, stats.applied_tokens, session.recovery.revision,
    );
    if let Some(view) = &session.recovery.materialized {
        output.push_str(&format!(
            "物化代次 {} · {} · 历史边界 {}\n\nM0\n{}\n\nM1\n{}\n\n",
            view.epoch,
            view.reason.key(),
            view.source_count,
            view.m0,
            view.m1,
        ));
    } else {
        output.push_str("尚未物化\n\n");
    }
    output.push_str("摘要原记录\n");
    output.push_str(&serde_json::to_string_pretty(&session.summaries).unwrap_or_default());
    output
}

/// 只显示当前agent最近请求的供应商事实，不把估算或缺失指标当命中。
fn cache_status(ui: &Ui) -> String {
    let usage = ui
        .agent()
        .and_then(|agent| {
            ui.snapshot
                .runs
                .values()
                .rev()
                .find(|run| run.agent == agent.id)
        })
        .and_then(|run| run.requests.last())
        .and_then(|request| request.usage.as_ref());
    let Some(usage) = usage else {
        return "缓存 —".into();
    };
    let read = usage
        .cache_read
        .map_or_else(|| "—".into(), |n| n.to_string());
    let write = usage
        .cache_write
        .map_or_else(|| "—".into(), |n| n.to_string());
    format!("缓存 {read}/{} · 写 {write}", usage.input)
}

pub(crate) struct Projection {
    pub blocks: Vec<crate::components::document::NativeBlock>,
    pub lines: Vec<Line<'static>>,
    pub items: Vec<ContentItem>,
    pub pages: Vec<Vec<Line<'static>>>,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContentItem {
    pub text: String,
    pub style: Style,
}
#[derive(Default)]
pub(crate) struct HistoryLines {
    messages: Vec<next_agent::Message>,
    ends: Vec<usize>,
    blocks: Vec<crate::components::document::NativeBlock>,
}
pub(crate) async fn prepare_tools(
    ui: &std::rc::Rc<std::cell::RefCell<Ui>>,
) -> next_agent::Result<()> {
    let sources = {
        let ui = ui.borrow();
        let agents = ui
            .desktop
            .arrange(ui.last_area)
            .into_iter()
            .filter_map(|place| ui.desktop.window(place.window))
            .filter_map(|window| ui.desktop.buffer(window.buffer))
            .filter(|buffer| buffer.content.kind == BufferKind::Conversation)
            .filter_map(|buffer| buffer.content.agent)
            .collect::<std::collections::BTreeSet<_>>();
        agents
            .into_iter()
            .filter_map(|agent| ui.snapshot.agents.get(&agent))
            .filter_map(|agent| ui.snapshot.sessions.get(&agent.session))
            .flat_map(|session| {
                session
                    .messages
                    .iter()
                    .rev()
                    .filter(|message| message.role == "tool")
                    .take(256)
            })
            .filter(|message| tool_preview::needed(&message.content))
            .map(|message| message.content.clone())
            .collect()
    };
    tool_preview::prepare(sources).await
}
/// 只复制可见会话尚未投影的消息后缀和活跃正文；CPU解析在持有状态借用之外执行
pub(crate) fn markdown_sources(ui: &Ui) -> Vec<crate::render::markdown::Source> {
    let agents = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|placement| ui.desktop.window(placement.window))
        .filter_map(|window| ui.desktop.buffer(window.buffer))
        .filter(|buffer| buffer.content.kind == BufferKind::Conversation)
        .filter_map(|buffer| buffer.content.agent)
        .collect::<std::collections::BTreeSet<_>>();
    let histories = ui.history_lines.borrow();
    let mut sources = Vec::new();
    for agent in agents {
        let Some(agent) = ui.snapshot.agents.get(&agent) else {
            continue;
        };
        if let Some(session) = ui.snapshot.sessions.get(&agent.session) {
            let common = histories.get(&agent.session).map_or(0, |history| {
                history
                    .messages
                    .iter()
                    .zip(&session.messages)
                    .take_while(|(old, new)| old == new)
                    .count()
            });
            sources.extend(
                session.messages[common..]
                    .iter()
                    .filter(|message| message.role == "assistant")
                    .map(|message| crate::render::markdown::Source {
                        owner: ui.diagram_cache_owner,
                        text: message.content.clone(),
                        live: false,
                        run: message.run,
                    }),
            );
        }
        if let Some(run) = ui
            .snapshot
            .runs
            .values()
            .rev()
            .find(|run| run.agent == agent.id)
            && (agent.current.is_some() || run.error.is_some())
        {
            sources.push(crate::render::markdown::Source {
                owner: ui.diagram_cache_owner,
                text: run.text.clone(),
                live: agent.current.is_some(),
                run: Some(run.id),
            });
        }
    }
    sources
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
            blocks: vec![],
            lines: styled_text(&text),
            items: vec![],
            pages: vec![],
        }
    }
}
pub(crate) fn build(
    ui: &Ui,
    kind: BufferKind,
    agent: Option<Id>,
    _query: &str,
    tool: Option<&crate::components::document::ToolRef>,
) -> Projection {
    match kind {
        BufferKind::Conversation => Projection {
            blocks: conversation::build(ui, agent.unwrap_or(0)),
            lines: vec![],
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
            "{}\n[{}] {} · {} · {} · Enter send · Alt+1–4 views · Ctrl+W windows · Ctrl+D exit",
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
                .unwrap_or_else(|| "无agent".into()),
            cache_status(ui)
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
                    .style(Style::group(if failed {
                        "diagnostic.error"
                    } else {
                        INK
                    }))
                })
                .collect();
            Projection {
                blocks: vec![],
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
                        TaskState::Failed | TaskState::Interrupted => "diagnostic.error",
                        TaskState::AwaitingInput | TaskState::AwaitingReview => {
                            "diagnostic.warning"
                        }
                        TaskState::Completed => ACCENT,
                        _ => INK,
                    };
                    ContentItem::new(safe(&format!(
                        "#{} {:?} · agent {:?} · v{}\n{}\n验收：{}",
                        t.id, t.state, t.assigned, t.revision, t.title, t.acceptance
                    )))
                    .style(Style::group(color))
                })
                .collect();
            Projection {
                blocks: vec![],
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
            let pages = pending
                .iter()
                .enumerate()
                .map(|(index, interaction)| {
                    let workspace = ui
                        .snapshot
                        .agents
                        .get(&interaction.agent)
                        .map(|agent| agent.workspace.display().to_string())
                        .unwrap_or_default();
                    let details =
                        serde_json::to_string_pretty(&interaction.kind).unwrap_or_default();
                    styled_text(&format!(
                        "REQUEST {} of {} · ↑↓ select\n\
                     Agent {} · Task {} · Run {} · Lease {}\n\
                     Workspace: {}\n\n{}\n\n\
                     y允许 / n拒绝 · /answer {} allow|deny|回答文本",
                        index + 1,
                        pending.len(),
                        interaction.agent,
                        interaction.task,
                        interaction.run,
                        interaction.lease,
                        workspace,
                        details,
                        interaction.id,
                    ))
                })
                .collect();
            Projection {
                blocks: vec![],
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
                    c.id,
                    c.name,
                    c.state,
                    c.epoch,
                    c.parent.as_deref().unwrap_or("根"),
                    c.retired,
                    c.pending_effects,
                    c.provides,
                    c.requires,
                    c.dependencies,
                    c.blockers,
                    c.failed_effect.as_ref()
                        .map(|effect| format!("\n清理失败：{effect}"))
                        .unwrap_or_default(),
                    c.error.as_ref()
                        .map(|error| format!("\n错误：{error}"))
                        .unwrap_or_default(),
                ));
            }
            Projection::text(text)
        }
        BufferKind::Tools | BufferKind::Diff => tool_details::build(ui, agent, tool),
        BufferKind::Summary => Projection::text(
            agent
                .and_then(|id| ui.snapshot.agents.get(&id))
                .and_then(|a| ui.snapshot.sessions.get(&a.session))
                .map(context_summary)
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

fn tool_preview(content: &str) -> String {
    tool_preview::ready(content)
}
