//! 邮件线程沿Markdown准备路径投影；分页与折叠归邮件Buffer。
use super::conversation::text;
use super::*;
use crate::components::document::NativeBlock;
use magumu_session_api::{Error, Mail, MailDelivery, Result, SchedulingWait};
use std::collections::BTreeMap;

const PREVIEW_LINES: usize = 4;
const PREVIEW_CHARS: usize = 280;
const THREADS_PER_PAGE: usize = 4;

/// 返回UTF-8安全的短预览，同时限制单段和多段长邮件。
fn preview(text: &str) -> &str {
    let mut lines = 0;
    for (count, (offset, ch)) in text.char_indices().enumerate() {
        if count == PREVIEW_CHARS || lines == PREVIEW_LINES {
            return &text[..offset];
        }
        if ch == '\n' {
            lines += 1;
        }
    }
    text
}

fn mail_buffer(ui: &Ui, agent: Id) -> Option<&crate::AppBuffer> {
    ui.agent_buffers
        .get(&agent)
        .and_then(|buffers| ui.desktop.buffer(buffers.mail))
        .map(|buffer| &buffer.content)
}

#[cfg(test)]
fn expanded(ui: &Ui, mail: &Mail) -> bool {
    mail_buffer(ui, mail.to)
        .or_else(|| mail_buffer(ui, mail.from))
        .is_some_and(|buffer| buffer.expanded_mail.contains(&mail.id))
}

fn body<'a>(ui: &Ui, agent: Id, mail: &'a Mail) -> &'a str {
    if mail_buffer(ui, agent)
        .is_some_and(|buffer| buffer.expanded_mail.contains(&mail.id))
    {
        &mail.text
    } else {
        preview(&mail.text)
    }
}

/// 将双方往返邮件归到最早可见原信；失去原信的回复保留自身身份。
fn threads(ui: &Ui, agent: Id) -> Vec<Vec<&Mail>> {
    let index = ui
        .snapshot
        .mail
        .iter()
        .filter(|mail| mail.to == agent || mail.from == agent)
        .map(|mail| (mail.id, mail))
        .collect::<BTreeMap<_, _>>();
    let mut threads: BTreeMap<Id, Vec<&Mail>> = BTreeMap::new();
    let mut roots = BTreeMap::new();
    for mail in index.values() {
        // Mail身份递增，reply_to在发送时已指向存在的原信。
        let root = mail
            .reply_to
            .and_then(|id| roots.get(&id).copied())
            .unwrap_or(mail.id);
        roots.insert(mail.id, root);
        threads.entry(root).or_default().push(mail);
    }
    threads.into_values().collect()
}

fn visible_threads(ui: &Ui, agent: Id) -> (Vec<Vec<&Mail>>, usize, usize) {
    let all = threads(ui, agent);
    let pages = all.len().div_ceil(THREADS_PER_PAGE).max(1);
    let page = mail_buffer(ui, agent)
        .map_or(0, |buffer| buffer.mail_page)
        .min(pages - 1);
    let end = all.len().saturating_sub(page * THREADS_PER_PAGE);
    let start = end.saturating_sub(THREADS_PER_PAGE);
    (
        all.into_iter().skip(start).take(end - start).collect(),
        page,
        pages,
    )
}

pub(super) fn sources(
    ui: &Ui,
    agent: Id,
) -> Vec<crate::render::markdown::Source> {
    visible_threads(ui, agent)
        .0
        .into_iter()
        .flatten()
        .map(|mail| crate::render::markdown::Source {
            owner: ui.diagram_cache_owner,
            text: body(ui, agent, mail).into(),
            live: false,
            run: None,
        })
        .collect()
}

pub(super) fn build(ui: &Ui, agent: Id) -> Vec<NativeBlock> {
    let (threads, page, pages) = visible_threads(ui, agent);
    if threads.is_empty() {
        return vec![text(styled_text(&ui.translation.label("mail-empty")))];
    }
    let heading = if pages > 1 {
        format!(
            "Agent 邮件 · 第 {}/{} 页 · Alt+x → 较早邮件 / 较新邮件",
            page + 1,
            pages
        )
    } else {
        format!("Agent 邮件 · {} 个线程", threads.len())
    };
    let mut blocks =
        vec![text(vec![Line::styled(heading, Style::group(MUTED))])];
    for thread in threads {
        let children = thread
            .into_iter()
            .flat_map(|mail| message_blocks(ui, agent, mail))
            .collect::<Vec<_>>();
        blocks.push(NativeBlock {
            card: Some((Style::group("user.surface"), 1)),
            children: children.into(),
            ..Default::default()
        });
    }
    blocks
}

fn message_blocks(ui: &Ui, agent: Id, mail: &Mail) -> Vec<NativeBlock> {
    let name = |id| {
        ui.snapshot
            .agents
            .get(&id)
            .or_else(|| ui.snapshot.retired_agents.get(&id))
            .map_or_else(|| format!("agent #{id}"), |agent| agent.name.clone())
    };
    let heading = if mail.from == agent {
        format!("发给 {}", name(mail.to))
    } else {
        format!("来自 {}", name(mail.from))
    };
    let mut metadata =
        format!("消息 #{} · {}", mail.id, delivery_label(ui, mail));
    if let Some(task) = mail.task {
        let kind = if ui.snapshot.turns.contains_key(&task) {
            "会话轮次"
        } else {
            "任务"
        };
        metadata.push_str(&format!(" · {kind} #{task}"));
    }
    if let Some(reply) = mail.reply_to {
        metadata.push_str(&format!(" · ↳ 回复 #{reply}"));
    }
    let mut blocks = vec![text(vec![
        Line::styled(
            heading,
            Style::group(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Line::styled(metadata, Style::group(MUTED)),
    ])];
    if let Some(wait) = mail_wait(ui, mail) {
        blocks.push(text(vec![Line::styled(
            waiting_label(&wait),
            Style::group(MUTED),
        )]));
    }
    blocks.extend(
        crate::render::markdown::ready(
            body(ui, agent, mail),
            false,
            ui.diagram_cache_owner,
        )
        .iter()
        .cloned(),
    );
    if preview(&mail.text).len() < mail.text.len() {
        let operation = if body(ui, agent, mail).len() == mail.text.len() {
            "收起"
        } else {
            "展开全文"
        };
        blocks.push(text(vec![Line::styled(
            format!(
                "{operation} · Alt+x → ui.mail.toggle :: {{\"mail\":{}}}",
                mail.id
            ),
            Style::group(MUTED),
        )]));
    }
    blocks.push(text(vec![Line::default()]));
    blocks
}

fn delivery_label(ui: &Ui, mail: &Mail) -> String {
    match mail.delivery {
        MailDelivery::Historical => "历史消息 · 交付记录缺失".into(),
        MailDelivery::Pending => "待交付".into(),
        MailDelivery::RecipientDestroyed => "尚未交付 · 接收方已销毁".into(),
        MailDelivery::Queued { execution } => {
            if let Some(record) = ui.snapshot.execution(execution)
                && record.state.terminal()
            {
                return format!(
                    "尚未交付 · 轮次 #{execution} · {:?}",
                    record.state
                );
            }
            format!("已排队 · 轮次 #{execution}")
        }
        MailDelivery::Delivered { run, request_index } => {
            let state = ui.snapshot.runs.get(&run).map(|run| &run.state);
            let label = match state {
                Some(RunState::Completed) => "处理轮次已完成",
                Some(RunState::Failed) => "处理轮次失败",
                Some(RunState::Cancelled) => "处理轮次已取消",
                Some(RunState::Interrupted) => "处理轮次已中断",
                Some(_) => "处理中",
                None => "已交付模型",
            };
            match request_index {
                Some(index) => format!(
                    "{label} · Run #{run} · 请求 #{}",
                    index.saturating_add(1)
                ),
                None => format!("{label} · 外部 Agent Run #{run}"),
            }
        }
    }
}

/// 等待视图以执行项为键，运行中的来信直接引用接收方活动执行。
fn mail_wait(ui: &Ui, mail: &Mail) -> Option<SchedulingWait> {
    match mail.delivery {
        MailDelivery::Queued { execution } => {
            ui.snapshot.scheduling.get(&execution).cloned()
        }
        MailDelivery::Pending => {
            let receiver = ui.snapshot.agents.get(&mail.to)?;
            if ui.snapshot.workspace_failures.contains_key(&mail.to) {
                return Some(SchedulingWait::WorkspaceUnavailable);
            }
            if !receiver.enabled {
                return Some(SchedulingWait::Disabled);
            }
            receiver
                .current
                .map(|execution| SchedulingWait::Busy { execution })
        }
        _ => None,
    }
}

fn waiting_label(wait: &SchedulingWait) -> String {
    match wait {
        SchedulingWait::WorkspaceUnavailable => {
            "等待 · 接收 Agent 的工作区不可用".into()
        }
        SchedulingWait::Disabled => "等待 · 接收Agent已停用".into(),
        SchedulingWait::Busy { execution } => {
            format!("等待 · 接收Agent正在执行轮次 #{execution}")
        }
        SchedulingWait::GlobalCapacity => "等待 · 全局并发名额".into(),
        SchedulingWait::ModelCapacity => "等待 · 模型并发名额".into(),
        SchedulingWait::Workspace { agent } => {
            format!("等待 · agent #{agent} 正在使用工作区")
        }
        SchedulingWait::Dependencies => "等待 · 前置任务或生命周期条件".into(),
    }
}

/// 动作与自定义键位共用严格参数解析。
pub(crate) fn mail_id(args: &serde_json::Value) -> Result<Id> {
    args.as_object()
        .filter(|args| args.len() == 1)
        .and_then(|args| args.get("mail"))
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| Error::InvalidArguments("mail必须为邮件ID".into()))
}

/// 指定ID可直接定位历史页；空参数操作最新长邮件。
pub(crate) fn toggle(ui: &mut Ui, args: &serde_json::Value) -> Result<()> {
    let agent = ui
        .focused_agent()
        .ok_or_else(|| Error::InvalidTransition("请先选择Agent会话".into()))?;
    let all = threads(ui, agent);
    let id = if args.is_null() {
        all.iter()
            .flatten()
            .rev()
            .find(|mail| preview(&mail.text).len() < mail.text.len())
            .map(|mail| mail.id)
            .ok_or_else(|| {
                Error::InvalidTransition("当前Agent没有长邮件".into())
            })?
    } else {
        mail_id(args)?
    };
    let position = all
        .iter()
        .position(|thread| thread.iter().any(|mail| mail.id == id))
        .ok_or_else(|| {
            Error::InvalidArguments("该邮件不属于当前Agent的邮件线程".into())
        })?;
    let page = (all.len() - 1 - position) / THREADS_PER_PAGE;
    open_for(ui, agent)?;
    let buffer = ui.agent_buffers[&agent].mail;
    let content = &mut ui.desktop.buffer_mut(buffer).unwrap().content;
    content.mail_page = page;
    if !content.expanded_mail.remove(&id) {
        content.expanded_mail.insert(id);
    }
    ui.content_generation = ui.content_generation.wrapping_add(1);
    Ok(())
}

/// 仅切换邮件线程页，保留会话窗口、Tab与正文阅读状态。
pub(crate) fn page(ui: &mut Ui, older: bool) -> Result<()> {
    let agent = ui
        .focused_agent()
        .ok_or_else(|| Error::InvalidTransition("请先选择Agent会话".into()))?;
    let (_, current, pages) = visible_threads(ui, agent);
    let next = if older {
        (current + 1).min(pages - 1)
    } else {
        current.saturating_sub(1)
    };
    open_for(ui, agent)?;
    let buffer = ui.agent_buffers[&agent].mail;
    ui.desktop.buffer_mut(buffer).unwrap().content.mail_page = next;
    ui.content_generation = ui.content_generation.wrapping_add(1);
    Ok(())
}

/// 在当前业务窗口或初始会话窗口打开当前Agent的独立邮件页。
pub(crate) fn open(ui: &mut Ui) -> Result<()> {
    let agent = ui
        .focused_agent()
        .ok_or_else(|| Error::InvalidTransition("请先选择Agent会话".into()))?;
    open_for(ui, agent)
}

fn open_for(ui: &mut Ui, agent: Id) -> Result<()> {
    let window = ui
        .desktop
        .focused()
        .filter(|_| {
            matches!(
                ui.focused_kind(),
                Some(BufferKind::Conversation | BufferKind::Mail)
            )
        })
        .or(ui.default_view_window)
        .ok_or_else(|| {
            Error::InvalidTransition("默认业务视图窗口已关闭".into())
        })?;
    ui.ensure_agent_buffers(agent);
    let buffer = ui.agent_buffers[&agent].mail;
    let index = ui
        .desktop
        .window(window)
        .and_then(|view| view.buffer_tabs.as_ref())
        .and_then(|tabs| tabs.iter().position(|id| *id == buffer));
    if let Some(index) = index {
        let focus = ui.desktop.focused();
        ui.select_buffer_tab(window, index)?;
        if let Some(focus) = focus {
            ui.focus_window(focus)?;
        }
    } else if let Some(previous) = ui
        .agent_slots
        .get(&(window, BufferKind::Mail))
        .copied()
        .filter(|previous| {
            ui.desktop.window(window).is_some_and(|view| {
                view.buffer == *previous
                    || view
                        .buffer_tabs
                        .as_ref()
                        .is_some_and(|tabs| tabs.contains(previous))
            })
        })
    {
        ui.desktop
            .replace_buffer_reference(window, previous, buffer)
            .map_err(|error| Error::InvalidTransition(error.to_string()))?;
    } else {
        ui.bind_window(window, buffer)?;
    }
    ui.agent_slots.insert((window, BufferKind::Mail), buffer);
    Ok(())
}

#[cfg(test)]
mod tests;
