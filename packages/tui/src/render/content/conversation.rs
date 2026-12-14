//! 历史缓存保存稳定正文和工具占位块；调用状态在投影时替换，更新进度不重排旧消息
use super::*;
use crate::components::document::{NativeBlock, ToolRef};
use magumu_session_api::{Message, ToolExecution};
const USER_BG: &str = "user.surface";
const TOOL_BG: &str = "tool.surface";

mod paged;

pub(super) fn build(ui: &Ui, agent: Id) -> Vec<NativeBlock> {
    build_for_buffer(
        ui,
        agent,
        ui.agent_buffers
            .get(&agent)
            .map(|buffers| buffers.conversation),
    )
}

pub(crate) fn build_for_buffer(
    ui: &Ui,
    agent: Id,
    buffer: Option<crate::framework::BufferId>,
) -> Vec<NativeBlock> {
    let Some(agent) = ui.snapshot.agents.get(&agent) else {
        return vec![text(styled_text(
            "请先使用 /agent <名称> <角色> 创建 agent",
        ))];
    };
    let source =
        buffer.and_then(|id| crate::components::history_pages::build(ui, id));
    let paged = source.as_ref().is_some_and(|view| {
        !matches!(view, crate::components::history_pages::View::Memory)
    });
    let mut blocks = source
        .and_then(|source| paged::blocks(ui, agent.id, source))
        .unwrap_or_else(|| {
            let index = ToolIndex::cached(ui, agent.id, agent.session);
            history(ui, agent.session, &index)
        });
    if paged
        && buffer.is_some_and(|buffer| {
            !crate::components::history_pages::at_tail(ui, buffer)
        })
    {
        return blocks;
    }
    if let Some(issue) = ui.snapshot.workspace_failures.get(&agent.id) {
        blocks.push(text(vec![Line::styled(
            format!("Agent #{} · 工作区不可用", agent.id),
            Style::group("diagnostic.error"),
        )]));
        blocks.push(text(styled_text(&format!(
            "{issue}\n修复后运行 /agent retry {}",
            agent.id,
        ))));
    }
    let latest = ui.snapshot.runs.values().rev().find(|run| {
        run.agent == agent.id
            && ui
                .snapshot
                .run_sessions
                .get(&run.id)
                .is_none_or(|session| *session == agent.session)
    });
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
        blocks.push(text(vec![Line::styled(label, Style::group(ACCENT))]));
        blocks.extend(
            crate::render::markdown::ready(
                &run.text,
                true,
                ui.diagram_cache_owner,
            )
            .iter()
            .cloned(),
        );
    }
    for item in ui.snapshot.interjections.iter().filter(|item| {
        item.agent == agent.id && !item.delivered && !item.withdrawn
    }) {
        blocks.push(text(styled_text(&format!(
            "插话 #{} · {}：{}",
            item.id,
            if item.run.is_some() {
                "等待工具组收尾"
            } else {
                "待发送"
            },
            item.text,
        ))));
    }
    // 只有未进入消息历史的在途调用才临时附在尾部，避免状态列表与历史重复
    let histories = ui.history_lines.borrow();
    let seen = histories.get(&agent.session).map(|history| &history.seen);
    for execution in ui
        .snapshot
        .tools
        .iter()
        .filter(|execution| execution.agent == agent.id)
    {
        let reference = ToolRef {
            run: execution.run,
            call: execution.id.clone(),
        };
        if (execution.finished_ms.is_none()
            || execution.state == "awaiting_batch")
            && seen.is_none_or(|seen| !seen.contains(&reference))
        {
            blocks.push(tool_card(
                ui,
                reference,
                vec![
                    Line::raw(format!("工具 {}", execution.name)),
                    Line::raw(arguments(&execution.arguments)),
                ]
                .into(),
                Some(execution),
            ));
        }
    }
    if let Some(run) = latest {
        if let Some(error) = &run.error {
            let archived = if paged {
                buffer.is_some_and(|buffer| {
                    crate::components::history_pages::archived(
                        ui, buffer, run.id,
                    )
                })
            } else {
                ui.snapshot.sessions.get(&agent.session).is_some_and(
                    |session| {
                        session.messages.iter().rev().any(|message| {
                            message.role == "assistant"
                                && message.run == Some(run.id)
                                && message.content == run.text
                        })
                    },
                )
            };
            if !run.text.is_empty() && !archived {
                blocks.extend(
                    crate::render::markdown::ready(
                        &run.text,
                        false,
                        ui.diagram_cache_owner,
                    )
                    .iter()
                    .cloned(),
                );
            }
            blocks.push(text(vec![Line::styled(
                format!(
                    "执行未完成 · {} · Run #{} · {}",
                    subject_label(&run.subject),
                    run.id,
                    run_state_label(&run.state),
                ),
                Style::group("diagnostic.error").add_modifier(Modifier::BOLD),
            )]));
            blocks.push(text(styled_text(&error.to_string())));
        } else if run.state == RunState::Completed && agent.current.is_none() {
            blocks.push(text(vec![Line::styled(
                match run.subject {
                    magumu_session_api::ExecutionSubject::ConversationTurn(
                        _,
                    ) => {
                        format!("本轮会话已完成 · Run #{}", run.id)
                    }
                    _ => format!(
                        "本次任务执行已完成 · 任务 #{} · 待人工验收",
                        run.task
                    ),
                },
                Style::group(ACCENT),
            )]));
        }
    }
    // 身份解析失败发生在Run分配前，仍必须在会话正文显示权威任务错误。
    if let Some(task) = ui
        .snapshot
        .tasks
        .values()
        .map(|task| &task.execution)
        .chain(ui.snapshot.turns.values().map(|turn| &turn.execution))
        .rev()
        .find(|task| task.assigned == Some(agent.id))
        && task.state == magumu_session_api::TaskState::Failed
        && task.attempts.is_empty()
        && let Some(error) = &task.error
    {
        blocks.push(text(vec![Line::styled(
            format!("任务 #{} 未启动：{error}", task.id),
            Style::group("diagnostic.error"),
        )]));
    }
    blocks
}
fn history(ui: &Ui, session_id: Id, index: &ToolIndex<'_>) -> Vec<NativeBlock> {
    let Some(session) = ui.snapshot.sessions.get(&session_id) else {
        return vec![];
    };
    let mut cache = ui.history_lines.borrow_mut();
    cache.retain(|id, _| ui.snapshot.sessions.contains_key(id));
    let history = cache.entry(session_id).or_default();
    let common = history.ends.len();
    if common < session.messages.len() {
        #[cfg(test)]
        {
            history.paired_scans +=
                session.messages.len() - history.paired_messages;
        }
        history.paired.extend(
            session.messages[history.paired_messages..]
                .iter()
                .filter(|message| message.role == "assistant")
                .flat_map(|message| {
                    message.calls.iter().filter_map(|call| {
                        index.find(message.run, &call.id, Some(&call.name))
                    })
                })
                .map(|source| (source.run, source.id.clone())),
        );
        history.paired_messages = session.messages.len();
    }
    for message in &session.messages[common..] {
        #[cfg(test)]
        {
            history.projected_messages += 1;
        }
        let start = history.blocks.len();
        history.blocks.extend(message_blocks(
            message,
            index,
            &history.paired,
            ui.diagram_cache_owner,
        ));
        for slot in start..history.blocks.len() {
            if let Some(reference) = &history.blocks[slot].tool {
                history.seen.insert(reference.clone());
                history.tool_slots.push(slot);
            }
        }
        history.ends.push(history.blocks.len());
    }
    let mut blocks = history.blocks.clone();
    // Only indexed placeholders need tool state projection; text stays shared.
    for &slot in &history.tool_slots {
        let block = &mut blocks[slot];
        let reference = block.tool.clone().expect("indexed tool placeholder");
        let source = index.find(Some(reference.run), &reference.call, None);
        *block = tool_card(ui, reference, block.lines.clone(), source);
    }
    if !session.summaries.is_empty() {
        blocks.push(text(vec![Line::styled(
            format!(
                "上下文：{} tokens · {} 条压缩记录（已保留原文）",
                session.context_tokens,
                session.summaries.len()
            ),
            Style::group(MUTED),
        )]));
    }
    blocks
}
fn subject_label(subject: &magumu_session_api::ExecutionSubject) -> String {
    match subject {
        magumu_session_api::ExecutionSubject::ConversationTurn(id) => {
            format!("会话轮次 #{id}")
        }
        magumu_session_api::ExecutionSubject::Task(id) => {
            format!("任务 #{id}")
        }
        magumu_session_api::ExecutionSubject::Subagent(id) => {
            format!("子任务 #{id}")
        }
    }
}
fn run_state_label(state: &RunState) -> &'static str {
    match state {
        RunState::Compressing => "压缩中",
        RunState::Queued => "排队中",
        RunState::Generating => "生成中",
        RunState::ExecutingTools => "执行工具中",
        RunState::AwaitingInput => "等待输入",
        RunState::Cancelling => "取消中",
        RunState::Completed => "已完成",
        RunState::Cancelled => "已取消",
        RunState::Failed => "失败",
        RunState::Interrupted => "已中断",
    }
}
fn message_blocks(
    message: &Message,
    index: &ToolIndex<'_>,
    paired: &std::collections::BTreeSet<(Id, String)>,
    cache_owner: u64,
) -> Vec<NativeBlock> {
    if message.role == "tool"
        && message
            .call_id
            .as_deref()
            .and_then(|id| index.find(message.run, id, None))
            .is_some_and(|source| {
                paired.contains(&(source.run, source.id.clone()))
            })
    {
        return vec![];
    }
    let mut blocks = Vec::new();
    if message.role == "user" {
        let mut lines = vec![Line::styled(
            "USER",
            Style::group(ACCENT).add_modifier(Modifier::BOLD),
        )];
        lines.extend(message.content.lines().map(|line| Line::raw(safe(line))));
        for part in &message.blocks {
            let description = match part {
                magumu_session_api::ContentBlock::Image { image } => format!(
                    "图片 {}×{} {} · {}字节 · {}",
                    image.width,
                    image.height,
                    image.mime,
                    image.bytes,
                    image.source,
                ),
                magumu_session_api::ContentBlock::Text { text } => text.clone(),
            };
            lines.push(Line::raw(safe(&description)));
        }
        blocks.push(card(lines, USER_BG));
        blocks.extend(crate::images::content_blocks(&message.blocks));
    } else if message.role == "tool" {
        let mut lines = vec![Line::styled(
            "TOOL · 历史结果（工具信息不可用）",
            Style::group(MUTED),
        )];
        lines.extend(styled_text(&tool_preview(&message.content)));
        blocks.push(card(lines, TOOL_BG));
        blocks.extend(crate::images::content_blocks(&message.blocks));
    } else {
        if !message.content.is_empty() {
            blocks.push(text(vec![Line::styled(
                message.role.to_uppercase(),
                Style::group(ACCENT).add_modifier(Modifier::BOLD),
            )]));
            blocks.extend(
                crate::render::markdown::ready(
                    &message.content,
                    false,
                    cache_owner,
                )
                .iter()
                .cloned(),
            );
        }
        for call in &message.calls {
            let source = index.find(message.run, &call.id, Some(&call.name));
            let mut block = card(
                vec![
                    Line::raw(format!(
                        "TOOL {} · {}",
                        safe(&call.name),
                        if message.run.is_none() && source.is_none() {
                            "历史调用（无法唯一关联）"
                        } else {
                            "等待执行"
                        }
                    )),
                    Line::styled(
                        arguments(&call.arguments),
                        Style::group(MUTED),
                    ),
                ],
                TOOL_BG,
            );
            block.tool = message
                .run
                .or_else(|| source.map(|source| source.run))
                .map(|run| ToolRef {
                    run,
                    call: call.id.clone(),
                });
            blocks.push(block);
        }
    }
    if let Some(finish) = &message.finish
        && let Some(error) = finish.error()
    {
        blocks.push(text(styled_text(&error.to_string())));
    }
    blocks.push(text(vec![Line::raw("")]));
    blocks
}
/// 一次建立索引，避免每张历史卡片再扫描所有调用。旧记录只能使用唯一call_id
struct ToolIndex<'a> {
    sources: &'a [ToolExecution],
    lookup: std::sync::Arc<ToolLookup>,
}
/// Existing blocks depend on resolved call identity, not lookup positions.
/// Appending an unrelated execution keeps their shared lines and pairings.
pub(super) fn tool_common_prefix(
    ui: &Ui,
    next: &magumu_session_api::Snapshot,
    session: &magumu_session_api::Session,
    history: &mut HistoryLines,
    common: usize,
) -> usize {
    let Some(lookup) = &history.tools else {
        return 0;
    };
    let old = ToolIndex {
        sources: &ui.snapshot.tools,
        lookup: lookup.clone(),
    };
    let new = ToolIndex::from_snapshot(next, lookup.agent);
    let common = session.messages[..common]
        .iter()
        .position(|message| !old.same_binding(&new, message))
        .unwrap_or(common);
    history.tools = Some(new.lookup);
    common
}
#[derive(Default)]
pub(super) struct ToolLookup {
    agent: Id,
    length: usize,
    exact: std::collections::BTreeMap<(Id, String), usize>,
    legacy: std::collections::BTreeMap<String, Option<usize>>,
}
impl<'a> ToolIndex<'a> {
    fn new(ui: &'a Ui, agent: Id) -> Self {
        Self::from_snapshot(&ui.snapshot, agent)
    }
    fn from_snapshot(
        snapshot: &'a magumu_session_api::Snapshot,
        agent: Id,
    ) -> Self {
        let mut exact = std::collections::BTreeMap::new();
        let mut legacy = std::collections::BTreeMap::new();
        for (position, source) in snapshot
            .tools
            .iter()
            .enumerate()
            .filter(|(_, source)| source.agent == agent)
        {
            exact.insert((source.run, source.id.clone()), position);
            legacy
                .entry(source.id.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(position));
        }
        Self {
            sources: &snapshot.tools,
            lookup: std::sync::Arc::new(ToolLookup {
                agent,
                length: snapshot.tools.len(),
                exact,
                legacy,
            }),
        }
    }
    fn cached(ui: &'a Ui, agent: Id, session: Id) -> Self {
        let mut histories = ui.history_lines.borrow_mut();
        let history = histories.entry(session).or_default();
        // Events edit execution fields; authoritative replacement checks
        // ordered identity in reconcile_history, even at the same sequence.
        if let Some(lookup) = &history.tools
            && lookup.agent == agent
            && lookup.length == ui.snapshot.tools.len()
        {
            return Self {
                sources: &ui.snapshot.tools,
                lookup: lookup.clone(),
            };
        }
        let index = Self::new(ui, agent);
        if history.tools.as_ref().is_some_and(|old| old.agent != agent) {
            history.truncate(0);
        }
        history.tools = Some(index.lookup.clone());
        index
    }
    fn find(
        &self,
        run: Option<Id>,
        id: &str,
        name: Option<&str>,
    ) -> Option<&'a ToolExecution> {
        let position = if let Some(run) = run {
            self.lookup.exact.get(&(run, id.to_owned())).copied()
        } else {
            self.lookup.legacy.get(id).copied().flatten()
        }?;
        let source = self.sources.get(position)?;
        if source.id != id || run.is_some_and(|run| source.run != run) {
            return None;
        }
        name.is_none_or(|name| name == source.name)
            .then_some(source)
    }
    fn binding(
        &self,
        run: Option<Id>,
        id: &str,
        name: Option<&str>,
    ) -> Option<(Id, &'a str, &'a str)> {
        self.find(run, id, name).map(|source| {
            (source.run, source.id.as_str(), source.name.as_str())
        })
    }
    fn same_binding(&self, other: &ToolIndex<'_>, message: &Message) -> bool {
        let same = |id: &str, name: Option<&str>| {
            self.binding(message.run, id, name)
                == other.binding(message.run, id, name)
        };
        message
            .calls
            .iter()
            .all(|call| same(&call.id, Some(&call.name)))
            && (message.role != "tool"
                || message.call_id.as_deref().is_none_or(|id| same(id, None)))
    }
}
fn tool_card(
    ui: &Ui,
    reference: ToolRef,
    fallback: std::sync::Arc<Vec<Line<'static>>>,
    source: Option<&ToolExecution>,
) -> NativeBlock {
    let current_view = source.and_then(|source| {
        ui.tool_views
            .get(&(source.run, source.id.clone()))
            .filter(|view| view.source == *source)
    });
    if (current_view.is_some()
        || source.is_some_and(|s| {
            s.finished_ms.is_some()
                && s.state != "awaiting_batch"
                && !ui.tool_views.contains_key(&(s.run, s.id.clone()))
        }))
        && let Some(block) = ui.tool_cards.borrow().get(&reference)
    {
        return block.clone();
    }
    let Some(source) = source else {
        let mut block = NativeBlock {
            lines: fallback,
            card: Some((Style::group(TOOL_BG), 1)),
            tool: Some(reference.clone()),
            ..Default::default()
        };
        if let Some(run) = ui.snapshot.runs.get(&reference.run)
            && matches!(
                run.state,
                RunState::Completed
                    | RunState::Cancelled
                    | RunState::Failed
                    | RunState::Interrupted
            )
        {
            let mut lines = block.lines.as_ref().clone();
            if let Some(first) = lines.first_mut() {
                *first = Line::styled(
                    format!("{} · 未执行 · {:?}", first, run.state),
                    Style::group(MUTED),
                );
            }
            block.lines = lines.into();
        }
        return block;
    };
    let elapsed = if source.finished_ms.is_some() {
        crate::feedback::tool_duration(source, ui.feedback_clock.now_ms())
    } else {
        "进行中 · 输入上沿显示耗时".into()
    };
    let mut lines = vec![
        Line::styled(
            format!(
                "TOOL {} · {} · {}",
                safe(&source.name),
                safe(crate::feedback::tool_state(&source.state)),
                elapsed
            ),
            Style::group(if source.error.is_some() {
                "diagnostic.error"
            } else {
                ACCENT
            })
            .add_modifier(Modifier::BOLD),
        ),
        Line::styled(arguments(&source.arguments), Style::group(MUTED)),
    ];
    let view = ui
        .tool_views
        .get(&(source.run, source.id.clone()))
        .filter(|view| view.source == *source);
    if let Some(error) = &source.error {
        lines.extend(styled_text(&error.to_string()));
    }
    if let Some(error) = view.and_then(|view| view.error.as_ref()) {
        lines.push(Line::styled(
            format!("展示回退：{error}"),
            Style::group(MUTED),
        ));
    }
    if !source.progress.is_empty() {
        lines.push(Line::styled("进度", Style::group(MUTED)));
        lines.extend(
            source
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
    let mut block = card(lines, TOOL_BG);
    block.tool = Some(reference.clone());
    if let Some(output) = view.and_then(|view| view.blocks.as_ref()) {
        let mut lines = block.lines.as_ref().clone();
        lines.push(Line::styled(
            if source.state == "awaiting_batch" {
                "已返回 · 等待同批工具"
            } else if source.finished_ms.is_some() {
                "结果"
            } else {
                "实时展示"
            },
            Style::group(MUTED),
        ));
        block.lines = lines.into();
        block.children = output.clone().into();
    } else if source.output.is_some() {
        let mut lines = block.lines.as_ref().clone();
        lines.push(Line::styled(
            "结果正在准备 · F5 查看原始记录",
            Style::group(MUTED),
        ));
        block.lines = lines.into();
    }
    let images = crate::images::tool_blocks(&ui.snapshot, source);
    if !images.is_empty() {
        std::sync::Arc::make_mut(&mut block.children).extend(images);
    }
    if view.is_some() {
        ui.tool_cards.borrow_mut().insert(reference, block.clone());
    }
    block
}
/// 只采样参数而不先序列化整个补丁/源码，避免大字符串重新进入收键线程
fn arguments(value: &serde_json::Value) -> String {
    fn sample(value: &serde_json::Value, depth: usize) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(text) => {
                Value::String(if text.chars().take(181).count() > 180 {
                    format!(
                        "{}…",
                        safe(&text.chars().take(180).collect::<String>())
                    )
                } else {
                    safe(text)
                })
            }
            Value::Array(items) if depth < 3 => Value::Array(
                items
                    .iter()
                    .take(4)
                    .map(|item| sample(item, depth + 1))
                    .chain((items.len() > 4).then(|| Value::String("…".into())))
                    .collect(),
            ),
            Value::Object(items) if depth < 3 => Value::Object(
                items
                    .iter()
                    .take(8)
                    .map(|(key, value)| (safe(key), sample(value, depth + 1)))
                    .collect(),
            ),
            Value::Array(_) | Value::Object(_) => Value::String("…".into()),
            _ => value.clone(),
        }
    }
    match value {
        serde_json::Value::Object(fields) if fields.is_empty() => {
            "参数：无".into()
        }
        serde_json::Value::Object(fields) => {
            let mut parts = fields
                .iter()
                .take(8)
                .map(|(key, value)| {
                    format!("{} = {}", safe(key), sample(value, 1))
                })
                .collect::<Vec<_>>();
            if fields.len() > 8 {
                parts.push(format!("另有 {} 项", fields.len() - 8));
            }
            format!("参数：{}", parts.join(" · "))
        }
        _ => format!("参数：{}", sample(value, 0)),
    }
}
pub(super) fn text(
    lines: impl Into<std::sync::Arc<Vec<Line<'static>>>>,
) -> NativeBlock {
    NativeBlock {
        lines: lines.into(),
        ..Default::default()
    }
}
fn card(lines: Vec<Line<'static>>, background: &str) -> NativeBlock {
    NativeBlock {
        lines: lines.into(),
        card: Some((Style::group(background), 1)),
        ..Default::default()
    }
}
#[cfg(test)]
mod tests;
