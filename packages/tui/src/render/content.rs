//! 业务快照到拥有型语义投影；历史与工具派生缓存不替代Journal原文
//!
//! 只为可见Buffer构造内容，同一帧共享同一投影；窗口宽度与实际颜色留给布局和paint
use super::*;
use crate::scene::text::{Line, Style};
use ratatui::style::Modifier;
const ACCENT: &str = "ui.accent";
const MUTED: &str = "ui.muted";
use crate::workspace::BufferKind;
use magumu_session_api::{Id, RunState};
mod chrome;
mod context_meter;
pub(crate) mod conversation;
pub(crate) mod mail;
pub(super) mod tool_details;
mod tool_preview;

/// Preserve the role preamble for both built-in prompt readers.
pub(crate) fn prompt_role(
    snapshot: &magumu_session_api::Snapshot,
    agent: &magumu_session_api::Agent,
) -> String {
    let role = snapshot.roles.get(&agent.role);
    format!(
        "Role: {}\n{}\n\n实际请求快照：\n{}",
        agent.role,
        role.map(|r| r.system_prompt.as_str())
            .unwrap_or("角色不可用"),
        ""
    )
}

/// Render the exact request records obtained by an explicit inspection.
pub(crate) fn prompt_projection(
    mut role: String,
    run: Option<&magumu_session_api::Run>,
) -> Projection {
    let requests = run
        .map(|run| {
            serde_json::to_string_pretty(&run.requests).unwrap_or_default()
        })
        .unwrap_or_else(|| "No run yet".into());
    role.push_str(&requests);
    Projection::text(role)
}

/// 显式摘要详情同时展示物化代次与回收状态，不把Applied字节误称净省token。
fn context_summary(session: &magumu_session_api::Session) -> String {
    let stats = &session.recovery.stats;
    let mut output = format!(
        "待回收 {} 字节 · 已应用 {} 字节 · 摘要版本 {}\n",
        stats.pending_tokens, stats.applied_tokens, session.recovery.revision,
    );
    if let Some(view) = &session.recovery.materialized {
        output.push_str(&format!(
            "摘要批次 {} · {} · 历史条目 {}\n\n基础摘要\n{}\n\n近期摘要\n{}\n\n",
            view.epoch,
            view.reason.key(),
            view.source_count,
            view.m0,
            view.m1,
        ));
    } else {
        output.push_str("尚未生成摘要\n\n");
    }
    output.push_str("摘要原记录\n");
    output.push_str(
        &serde_json::to_string_pretty(&session.summaries).unwrap_or_default(),
    );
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
    let read = cache_percent(usage.cache_read, usage.input);
    let write = usage
        .cache_write
        .map_or_else(|| "—".into(), |n| n.to_string());
    format!("缓存 {read} · 写 {write}")
}

/// 缓存命中以供应商总输入为分母；缺失或零分母均不能解释为零命中。
fn cache_percent(read: Option<u64>, input: u64) -> String {
    match read {
        Some(read) if input > 0 => {
            format!("{:.1}%", read as f64 * 100.0 / input as f64)
        }
        _ => "—".into(),
    }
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
    /// 可选语义行；末行空白属于条目间距，沿同一几何路径计数。
    pub styled_lines: Option<Vec<Line<'static>>>,
    pub style: Style,
    pub target: Option<crate::workspace::buffers::Target>,
    pub task_node: Option<std::sync::Arc<crate::task_graph::Node>>,
}
#[derive(Default)]
pub(crate) struct HistoryLines {
    ends: Vec<usize>,
    blocks: Vec<crate::components::document::NativeBlock>,
    tools: Option<std::sync::Arc<conversation::ToolLookup>>,
    tool_slots: Vec<usize>,
    seen: std::collections::BTreeSet<crate::components::document::ToolRef>,
    paired: std::collections::BTreeSet<(Id, String)>,
    paired_messages: usize,
    #[cfg(test)]
    paired_scans: usize,
    #[cfg(test)]
    projected_messages: usize,
}
impl HistoryLines {
    /// 快照替换前按旧/新原文比较后缀边界，缓存只持共享块和位置。
    pub(crate) fn truncate(&mut self, common: usize) {
        if common >= self.ends.len() {
            return;
        }
        self.ends.truncate(common);
        self.blocks.truncate(self.ends.last().copied().unwrap_or(0));
        self.paired.clear();
        self.paired_messages = 0;
        self.tool_slots.retain(|slot| *slot < self.blocks.len());
        self.seen = self
            .tool_slots
            .iter()
            .filter_map(|slot| self.blocks[*slot].tool.clone())
            .collect();
    }
}
pub(crate) fn history_usage(ui: &Ui) -> (usize, usize) {
    ui.history_lines.borrow().values().fold(
        (0, 0),
        |(messages, blocks), history| {
            (messages + history.ends.len(), blocks + history.blocks.len())
        },
    )
}

pub(crate) fn reconcile_history(ui: &Ui, next: &magumu_session_api::Snapshot) {
    // Authoritative replacement may change tools at the same sequence/length.
    ui.tool_cards.borrow_mut().clear();
    let mut cache = ui.history_lines.borrow_mut();
    let same_tools = std::cell::OnceCell::new();
    cache.retain(|id, history| {
        let Some(session) = next.sessions.get(id) else {
            return false;
        };
        let common = ui.snapshot.sessions.get(id).map_or(0, |old| {
            old.messages
                .iter()
                .zip(&session.messages)
                .take(history.ends.len())
                .take_while(|(old, new)| old == new)
                .count()
        });
        let unchanged = same_tools.get_or_init(|| {
            ui.snapshot.tools.len() == next.tools.len()
                && ui.snapshot.tools.iter().zip(&next.tools).all(
                    |(old, new)| {
                        old.agent == new.agent
                            && old.run == new.run
                            && old.id == new.id
                            && old.name == new.name
                    },
                )
        });
        let common = if *unchanged {
            common
        } else {
            conversation::tool_common_prefix(ui, next, session, history, common)
        };
        history.truncate(common);
        true
    });
}
pub(crate) async fn prepare_tools(
    ui: &std::rc::Rc<std::cell::RefCell<Ui>>,
) -> magumu_session_api::Result<()> {
    let sources = {
        let ui = ui.borrow();
        let agents = ui
            .desktop
            .arrange(ui.last_area)
            .into_iter()
            .filter_map(|place| ui.desktop.window(place.window))
            .filter_map(|window| ui.desktop.buffer(window.buffer))
            .filter(|buffer| buffer.content.kind == BufferKind::Conversation)
            .filter(|buffer| {
                !crate::components::history_pages::uses_paged_projection(
                    &ui, buffer.id,
                )
            })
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
pub(crate) fn markdown_sources(
    ui: &Ui,
) -> Vec<crate::render::markdown::Source> {
    let agents = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|placement| ui.desktop.window(placement.window))
        .filter_map(|window| ui.desktop.buffer(window.buffer))
        .filter(|buffer| buffer.content.kind == BufferKind::Conversation)
        .filter_map(|buffer| buffer.content.agent)
        .collect::<std::collections::BTreeSet<_>>();
    let mail_agents = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .filter_map(|place| ui.desktop.window(place.window))
        .filter_map(|window| ui.desktop.buffer(window.buffer))
        .filter(|buffer| buffer.content.kind == BufferKind::Mail)
        .filter_map(|buffer| buffer.content.agent)
        .collect::<std::collections::BTreeSet<_>>();
    let histories = ui.history_lines.borrow();
    let mut sources = Vec::new();
    for agent in mail_agents {
        sources.extend(mail::sources(ui, agent));
    }
    for agent in agents {
        let Some(agent) = ui.snapshot.agents.get(&agent) else {
            continue;
        };
        if !crate::components::history_pages::managed_agent(ui, agent.id)
            && let Some(session) = ui.snapshot.sessions.get(&agent.session)
        {
            let common = histories
                .get(&agent.session)
                .map_or(0, |history| history.ends.len());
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
        sources.extend(crate::components::history_pages::markdown_sources(
            ui, agent.id,
        ));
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
            styled_lines: None,
            style: Style::default(),
            target: None,
            task_node: None,
        }
    }
    pub fn line_count(&self) -> usize {
        self.styled_lines
            .as_ref()
            .map_or_else(|| self.text.split('\n').count(), Vec::len)
    }
    pub fn display_lines(&self, selected: bool) -> Vec<Line<'static>> {
        use crate::scene::text::Span;
        let styled = self.styled_lines.is_some();
        let mut lines = self.styled_lines.clone().unwrap_or_else(|| {
            self.text
                .split('\n')
                .map(|text| Line::styled(text.to_owned(), self.style.clone()))
                .collect()
        });
        for (row, line) in lines.iter_mut().enumerate() {
            if styled && line.spans.is_empty() {
                continue;
            }
            let prefix = if row == 0 && selected { "▸ " } else { "  " };
            line.spans.insert(0, Span::raw(prefix));
            if selected && (!styled || row == 0) {
                line.style =
                    line.style.clone().patch(Style::group("ui.selected"));
            }
        }
        lines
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
/// 条目样式经内容服务传递，侧栏绘制时将它用于状态线。
pub(super) fn sidebar_lines(
    item: &ContentItem,
    selected: bool,
) -> impl Iterator<Item = Line<'static>> + '_ {
    use crate::scene::{Overflow, text::Span};

    let row_style = if selected {
        Style::group("sidebar.selected")
    } else {
        Style::default()
    };
    item.text.split('\n').map(move |text| {
        let marker = if item.style.groups.is_empty() {
            Span::raw("  ")
        } else {
            Span::styled("│ ", item.style.clone())
        };
        let mut line = Line::from(vec![marker, Span::raw(text.to_owned())]);
        line.style = row_style.clone();
        line.overflow = Overflow::Clip;
        line
    })
}
pub(crate) fn build(
    ui: &Ui,
    kind: BufferKind,
    agent: Option<Id>,
    _query: &str,
    tool: Option<&crate::components::document::ToolRef>,
) -> Projection {
    match kind {
        BufferKind::Mail => Projection {
            blocks: agent.map(|id| mail::build(ui, id)).unwrap_or_default(),
            lines: if agent.is_none() {
                styled_text(&ui.translation.label("mail-empty"))
            } else {
                vec![]
            },
            items: vec![],
            pages: vec![],
        },
        BufferKind::Conversation => Projection {
            blocks: agent
                .map(|id| conversation::build(ui, id))
                .unwrap_or_default(),
            lines: vec![],
            items: vec![],
            pages: vec![],
        },
        BufferKind::Header | BufferKind::Status => chrome::build(ui, kind),
        BufferKind::Agents => {
            let targets = ui.sidebar.targets(&ui.snapshot);
            let items = targets
                .iter()
                .map(|target| {
                    let crate::state::sidebar::Target::Agent(id) = target
                    else {
                        let crate::state::sidebar::Target::Group(id) = target
                        else {
                            unreachable!()
                        };
                        let group = ui
                            .snapshot
                            .collaboration
                            .groups
                            .iter()
                            .find(|group| group.id == *id)
                            .unwrap();
                        return ContentItem::new(safe(&format!(
                            "群 {} · {}",
                            group.id, group.name,
                        )));
                    };
                    let a = &ui.snapshot.agents[id];
                    let status = ui.sidebar_status(a);
                    let unread = ui.unread(a.id);
                    let badge = if unread > 0 {
                        format!(" +{unread}")
                    } else {
                        String::new()
                    };
                    ContentItem::new(safe(&format!(
                        "{} {}\n{}{badge} · {}",
                        a.id,
                        a.name,
                        status.label(),
                        a.role,
                    )))
                    .style(Style::group(status.highlight()))
                })
                .collect();
            Projection {
                blocks: vec![],
                lines: styled_text(&format!(
                    "{}{}",
                    ui.sidebar.heading(),
                    if targets.is_empty() {
                        "\n没有匹配的会话"
                    } else {
                        ""
                    }
                )),
                items,
                pages: vec![],
            }
        }
        BufferKind::Tasks => Projection {
            blocks: vec![],
            lines: vec![],
            items: crate::task_graph::items(&ui.snapshot),
            pages: vec![],
        },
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
                        serde_json::to_string_pretty(&interaction.kind)
                            .unwrap_or_default();
                    styled_text(&format!(
                        "REQUEST {} of {} · ↑↓ select\n\
                     Agent {} · Task {} · Run {} · Lease {}\n\
                     Workspace: {}\n\n{}\n\n\
                     y/n用于授权或资源确认 · /answer {} 回答（选项见详情）",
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
        BufferKind::Tools | BufferKind::Diff => {
            tool_details::build(ui, agent, tool)
        }
        BufferKind::Summary => Projection::text(
            agent
                .and_then(|id| ui.snapshot.agents.get(&id))
                .and_then(|a| ui.snapshot.sessions.get(&a.session))
                .map(context_summary)
                .unwrap_or_default(),
        ),
        BufferKind::Prompt => agent
            .and_then(|id| ui.snapshot.agents.get(&id))
            .map(|agent| {
                let actual = ui
                    .snapshot
                    .runs
                    .values()
                    .rev()
                    .find(|run| run.agent == agent.id);
                prompt_projection(prompt_role(&ui.snapshot, agent), actual)
            })
            .unwrap_or_else(|| Projection::text(String::new())),
        BufferKind::Buffers => crate::workspace::buffers::project(ui, _query),
        _ => Projection::text(String::new()),
    }
}

fn tool_preview(content: &str) -> String {
    tool_preview::ready(content)
}
