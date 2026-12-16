//! 原生动作只处理语义操作，不解析物理按键
use crate::{BufferKind, Ui, View, framework};
use magumu_session_api::{Command, Error, Result};
use unicode_segmentation::UnicodeSegmentation;
#[derive(Debug)]
pub(crate) enum Outcome {
    Done(Option<Box<Command>>),
    Submit(String),
    Complete,
    AcceptCandidate,
}
fn sidebar_action(
    ui: &mut Ui,
    id: &str,
    args: &serde_json::Value,
) -> Result<Outcome> {
    if ui.focused_kind() != Some(BufferKind::Agents) {
        return Err(Error::InvalidTransition("请先聚焦会话列表".into()));
    }
    match id {
        "sidebar.search" => ui.sidebar.searching = true,
        "sidebar.insert" => {
            let text =
                args.get("text").and_then(|v| v.as_str()).ok_or_else(|| {
                    Error::InvalidTransition("缺少搜索文字".into())
                })?;
            ui.sidebar.query.push_str(text);
        }
        "sidebar.backspace" => {
            if let Some((start, _)) =
                ui.sidebar.query.grapheme_indices(true).next_back()
            {
                ui.sidebar.query.truncate(start);
            }
        }
        "sidebar.exit" => ui.sidebar_search_exit()?,
        "sidebar.open" => ui.sidebar_move(0)?,
        _ => {
            return Err(Error::InvalidTransition(format!("未知侧栏动作 {id}")));
        }
    }
    ui.sidebar_refresh();
    Ok(Outcome::Done(None))
}
#[test]
fn action_outcome_keeps_large_commands_off_the_input_stack() {
    assert!(std::mem::size_of::<Outcome>() <= 4 * std::mem::size_of::<usize>());
}
pub(crate) fn descriptors()
-> Vec<crate::components::action_registry::Descriptor> {
    // 动作清单由提供者声明，不从任何键位定义反推
    [
        "ui.quit",
        "sidebar.search",
        "sidebar.insert",
        "sidebar.backspace",
        "sidebar.exit",
        "sidebar.open",
        "group.create",
        "group.open",
        "group.rename",
        "group.members",
        "group.roles",
        "group.pause",
        "group.task",
        "group.reply",
        "group.mention",
        "group.input",
        "group.up",
        "group.down",
        "group.field.next",
        "group.field.previous",
        "group.pick.up",
        "group.pick.down",
        "group.pick.toggle",
        "group.submit",
        "group.refresh",
        "group.route",
        "group.retry",
        "group.tasks",
        "group.member_group",
        "ui.terminal.open",
        "ui.terminal.close",
        "ui.terminal.enter",
        "ui.terminal.escape",
        "ui.mouse.toggle",
        "ui.which_key.toggle",
        "ui.messages",
        "keymap.insert",
        "keymap.backspace",
        "keymap.details",
        "keymap.back",
        "output.visual",
        "output.lines",
        "output.left",
        "output.right",
        "output.up",
        "output.down",
        "output.home",
        "output.end",
        "output.copy",
        "output.source",
        "output.clear",
        "ui.cancel",
        "ui.escape",
        "ui.window.vsplit",
        "ui.window.split",
        "ui.window.next",
        "ui.window.close",
        "ui.window.detach",
        "ui.window.float",
        "ui.tab.new",
        "ui.tab.close",
        "ui.tab.next",
        "ui.tab.previous",
        "ui.focus_editor",
        "ui.view.agents",
        "ui.view.tasks",
        "ui.view.inbox",
        "ui.view.runtime",
        "ui.agent.previous",
        "ui.agent.next",
        "ui.detail.tools",
        "ui.tool.details",
        "ui.mail.toggle",
        "ui.mail.open",
        "ui.mail.previous",
        "ui.mail.next",
        "ui.detail.diff",
        "ui.detail.summary",
        "ui.detail.prompt",
        "ui.detail.palette",
        "ui.detail.modal_inbox",
        "ui.scroll",
        "ui.scroll.page_up",
        "ui.scroll.page_down",
        "ui.scroll.top",
        "ui.scroll.bottom",
        "ui.select.up",
        "ui.select.down",
        "ui.command.start",
        "ui.command.panel",
        "ui.buffer.next",
        "ui.buffer.previous",
        "ui.buffer.select",
        "ui.buffer.close",
        "agent.task.accept",
        "agent.task.create",
        "agent.task.assign",
        "agent.task.start",
        "agent.task.dependencies",
        "agent.task.split",
        "agent.task.rework",
        "agent.task.details",
        "agent.task.pause",
        "agent.task.resume",
        "agent.task.cancel",
        "agent.approval.allow",
        "agent.approval.deny",
        "candidate.up",
        "candidate.down",
        "candidate.accept",
        "candidate.submit",
        "candidate.dismiss",
        "edit.insert",
        "edit.vim",
        "edit.copy",
        "edit.paste",
        "edit.submit",
        "edit.paste_image",
        "edit.external",
        "role.external",
        "edit.remove_image",
        "edit.newline",
        "edit.backspace",
        "edit.delete",
        "edit.left",
        "edit.right",
        "edit.home",
        "edit.end",
        "edit.up",
        "edit.down",
        "edit.history.previous",
        "edit.history.next",
        "edit.complete",
        "palette.insert",
        "palette.backspace",
        "palette.up",
        "palette.down",
        "palette.submit",
        "palette.complete",
        "buffers.insert",
        "buffers.backspace",
        "buffers.open",
        "buffers.close",
    ]
    .into_iter()
    .map(|id| crate::components::action_registry::Descriptor {
        id: id.into(),
        name: crate::command_panel::action_name(id),
        scope: if id.starts_with("agent.")
            || id.starts_with("edit.")
            || id.starts_with("ui.agent.")
            || matches!(id, "ui.command.start" | "ui.focus_editor")
        {
            "agent"
        } else if id.starts_with("ui.") || id.starts_with("group.") {
            "global"
        } else {
            "window"
        }
        .into(),
        description: if id == "ui.tool.details" {
            "查看指定Run与调用ID的工具详情"
        } else if id == "ui.mail.toggle" {
            "展开或收起最新长邮件；可用mail参数指定消息ID"
        } else {
            "内置语义动作"
        }
        .into(),
        version: 1,
        parameters: if id == "ui.tool.details" {
            composition_compat::Shape::Record(std::collections::BTreeMap::from(
                [
                    (
                        "run".into(),
                        composition_compat::Shape::Integer {
                            signed: false,
                            bits: 64,
                        },
                    ),
                    ("call".into(), composition_compat::Shape::String),
                ],
            ))
        } else if id == "ui.mail.toggle" {
            composition_compat::Shape::Dynamic
        } else if id == "ui.buffer.select" {
            composition_compat::Shape::Record(std::collections::BTreeMap::from(
                [(
                    "index".into(),
                    composition_compat::Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                )],
            ))
        } else if id == "ui.scroll" {
            composition_compat::Shape::Record(std::collections::BTreeMap::from(
                [(
                    "lines".into(),
                    composition_compat::Shape::Integer {
                        signed: true,
                        bits: 64,
                    },
                )],
            ))
        } else if id.starts_with("ui.") && id != "ui.window.split" {
            composition_compat::Shape::Null
        } else {
            composition_compat::Shape::Dynamic
        },
        types: Default::default(),
    })
    .collect()
}
pub(crate) fn execute(
    ui: &mut Ui,
    id: &str,
    args: &serde_json::Value,
) -> Result<Outcome> {
    validate(id, args)?;
    if id.starts_with("sidebar.") {
        return sidebar_action(ui, id, args);
    }
    if ui.focused_kind() == Some(BufferKind::Agents)
        && matches!(id, "ui.buffer.next" | "ui.buffer.previous")
    {
        ui.sidebar_cycle();
        return Ok(Outcome::Done(None));
    }
    if id.starts_with("group.") {
        return ui.group_action(id);
    }
    if id == "ui.focus_editor" && ui.group_context().is_ok() {
        ui.group_focus_input(ui.group_context()?)?;
        return Ok(Outcome::Done(None));
    }
    if id == "ui.escape" && ui.group_mode() == Some("group_form") {
        ui.group_close_form()?;
        return Ok(Outcome::Done(None));
    }
    if crate::tool_inspection::focused(ui)
        && (id.starts_with("buffers.") || id == "ui.escape")
        && crate::tool_inspection::action(ui, id, args)?
    {
        return Ok(Outcome::Done(None));
    }
    if (id.starts_with("agent.task.")
        && ui.focused_kind() != Some(BufferKind::Tasks))
        || (id.starts_with("agent.approval.")
            && ui.focused_kind() != Some(BufferKind::Inbox))
        || (id.starts_with("candidate.")
            && ui.focused_kind() != Some(BufferKind::Editor))
        || (id.starts_with("palette.")
            && ui.focused_kind() != Some(BufferKind::Palette))
        || (id.starts_with("buffers.")
            && ui.focused_kind() != Some(BufferKind::Buffers))
    {
        return Err(Error::InvalidTransition(format!(
            "动作与焦点Buffer不符：{id}"
        )));
    }
    if crate::vim::enabled(ui)
        && (matches!(id, "candidate.accept" | "candidate.submit")
            || id.starts_with("edit.history."))
    {
        ui.pane().undo.split();
    }
    let movement = id == "edit.vim" && !crate::vim::changes_text(ui, args);
    let before =
        if movement || matches!(id, "ui.command.start" | "palette.submit") {
            None
        } else {
            ui.edit_before()
        };
    let notification_revision = ui.failure_notification_revision();
    let result = run(ui, id, args);
    if let Err(error) = &result {
        if ui.failure_notification_revision() == notification_revision {
            crate::command_panel::notify_action_failure(ui, error);
        }
        tracing::warn!(
            event = "tui_action_rejected",
            error_kind = error.kind(),
            modal_active = ui.desktop.modal().is_some(),
            "界面动作被拒绝"
        );
    }
    if crate::vim::enabled(ui)
        && matches!(id, "candidate.accept" | "candidate.submit")
    {
        crate::vim::completion::applied(ui, &before);
    }
    ui.edit_after(before);
    if movement {
        crate::vim::moved(ui);
    }
    if crate::vim::enabled(ui)
        && (id.starts_with("candidate.") || id.starts_with("edit.history."))
    {
        ui.pane().undo.split();
    }
    if ui.focused_editable()
        && id.starts_with("edit.")
        && let Some(window) = ui.desktop.focused()
    {
        ui.desktop.viewport_mut(window).unwrap().follow = true;
    }
    result
}
pub(crate) fn validate(id: &str, args: &serde_json::Value) -> Result<()> {
    let valid = match id {
        "agent.task.create"
        | "agent.task.assign"
        | "agent.task.dependencies"
        | "agent.task.split"
        | "agent.task.rework" => Ui::task_control_parameters(id, args),
        "edit.vim" => args.as_object().is_some_and(|args| {
            args.len() == 1
                && args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .is_some_and(|key| crate::keymap::parse_key(key).is_ok())
        }),
        "ui.tool.details" => tool_reference(args).is_ok(),
        "ui.mail.toggle" => {
            args.is_null()
                || crate::render::content::mail::mail_id(args).is_ok()
        }
        "sidebar.insert" | "edit.insert" | "palette.insert"
        | "buffers.insert" | "keymap.insert" => {
            args.as_object().is_some_and(|args| {
                args.len() == 1
                    && args.get("text").is_some_and(|text| text.is_string())
            })
        }
        "ui.buffer.select" => buffer_index(args).is_ok(),
        "ui.scroll" => args.as_object().is_some_and(|args| {
            args.len() == 1
                && args.get("lines").and_then(|lines| lines.as_i64()).is_some()
        }),
        "role.external" => args.as_object().is_some_and(|args| {
            args.len() == 1
                && args
                    .get("role")
                    .and_then(|r| r.as_str())
                    .is_some_and(|r| !r.is_empty())
        }),
        "ui.window.split" => {
            args.is_null()
                || args.as_object().is_some_and(|args| {
                    args.len() == 1
                        && matches!(
                            args.get("axis").and_then(|axis| axis.as_str()),
                            Some("horizontal" | "vertical")
                        )
                })
        }
        _ => {
            args.is_null()
                || args.as_object().is_some_and(|args| args.is_empty())
        }
    };
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidArguments(format!(
            "Action参数不符合契约：{id}"
        )))
    }
}
fn tool_reference(
    args: &serde_json::Value,
) -> Result<crate::components::document::ToolRef> {
    let invalid = || Error::InvalidArguments("工具详情需要run/call".into());
    let fields = args.as_object().ok_or_else(invalid)?;
    let run = fields
        .get("run")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(invalid)?;
    let call = fields
        .get("call")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(invalid)?;
    if fields.len() != 2 || run == 0 || call.is_empty() || call.len() > 512 {
        return Err(invalid());
    }
    Ok(crate::components::document::ToolRef {
        run,
        call: call.into(),
    })
}
/// 动作序号从1开始；在进入窗口操作前完成类型及宿主位宽检查。
fn buffer_index(args: &serde_json::Value) -> Result<usize> {
    args.as_object()
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get("index"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| {
            Error::InvalidArguments("内容页签index须为从1开始的整数".into())
        })
}

fn run(ui: &mut Ui, id: &str, args: &serde_json::Value) -> Result<Outcome> {
    if id.starts_with("keymap.") {
        ui.keymap_browser_action(id, args)?;
        return Ok(Outcome::Done(None));
    }
    if id.starts_with("output.") {
        crate::workspace::selection::execute(ui, id)?;
        return Ok(Outcome::Done(None));
    }
    let mut command = None;
    match id {
        "edit.vim" => return crate::vim::key(ui, args),
        "ui.quit" => ui.quitting = true,
        "ui.messages" => ui.open_messages()?,
        "ui.which_key.toggle" => {
            ui.which_key.enabled_override = Some(!ui.which_key_enabled());
            ui.sync_which_key();
        }
        "ui.cancel" => {
            if ui.focused_editable() {
                ui.pane().cancel_attachment_read();
            }
            if ui.focused_editable()
                && (!ui.pane().editor.text.is_empty()
                    || !ui.pane().attachments.is_empty())
            {
                ui.pane().cancel_attachment_read();
                ui.pane().attachments.clear();
                ui.pane().editor.take();
            } else if ui.focused_kind() != Some(BufferKind::Extension) {
                command = ui
                    .agent()
                    .map(|agent| Command::CancelCurrent { agent: agent.id });
            }
        }
        "ui.escape" => {
            if ui.focused_editable() {
                ui.pane().cancel_attachment_read();
            }
            if ui
                .desktop
                .focused()
                .and_then(|id| ui.desktop.active_member(id))
                .is_some_and(|member| {
                    matches!(member.mode, framework::WindowMode::Floating(_))
                })
            {
                ui.close_focused()?;
                ui.stop_press = None;
            } else if let Some(close) = crate::components::btw_views::escape(ui)
            {
                command = Some(close);
            } else if let Some(agent) = ui.agent()
                && let Some(task) = agent.current
                && let Some(run) = ui
                    .snapshot
                    .execution(task)
                    .and_then(|execution| execution.attempts.last())
                    .copied()
            {
                let agent = agent.id;
                let now = std::time::Instant::now();
                let window = std::time::Duration::from_millis(
                    ui.keymaps.config.stop_escalation_ms.unwrap_or(800),
                );
                let force = ui.stop_press.is_some_and(|(owner, at)| {
                    owner == run && now.duration_since(at) <= window
                });
                ui.stop_press = Some((run, now));
                ui.notify(
                    crate::notifications::Level::Info,
                    if force {
                        "升级取消：等待已接受工具真实排空"
                    } else {
                        "温和停止：工具组收尾后停止；连续 Esc 升级取消"
                    },
                );
                command = Some(Command::StopCurrent { agent, force });
            } else {
                ui.stop_press = None;
            }
        }
        "ui.window.vsplit" => {
            ui.split_focused(framework::Axis::Horizontal)?;
        }
        "ui.window.split" => {
            ui.split_focused(
                if args.get("axis").and_then(|value| value.as_str())
                    == Some("horizontal")
                {
                    framework::Axis::Horizontal
                } else {
                    framework::Axis::Vertical
                },
            )?;
        }
        "ui.window.next" => ui.cycle_focus(1)?,
        "ui.window.close" => ui.close_focused()?,
        "ui.window.detach" => ui.detach_focused()?,
        "ui.tab.close" => ui.close_current_tab()?,
        "ui.buffer.close" => ui.close_focused_buffer()?,
        "ui.window.float" => ui.toggle_float()?,
        "ui.tab.new" => ui.new_tab()?,
        "ui.tab.next" => ui.cycle_tab(1)?,
        "ui.tab.previous" => ui.cycle_tab(-1)?,
        "ui.buffer.next" => ui.cycle_buffer_tab(1)?,
        "ui.buffer.previous" => ui.cycle_buffer_tab(-1)?,
        "ui.buffer.select" => {
            let index = buffer_index(args)?;
            let window = ui.desktop.focused().ok_or_else(|| {
                Error::InvalidTransition("没有焦点窗口".into())
            })?;
            ui.select_buffer_tab(window, index)?;
        }
        "ui.command.panel" => {
            ui.open_detail(BufferKind::Palette, true)?;
        }
        "ui.focus_editor" => ui.focus_editor()?,
        "ui.view.agents" => ui.select_view(View::Agents)?,
        "ui.view.tasks" => ui.select_view(View::Tasks)?,
        "ui.view.inbox" => ui.select_view(View::Inbox)?,
        "ui.view.runtime" => ui.select_view(View::Components)?,
        "ui.agent.previous" | "ui.agent.next" => {
            if ui.desktop.modal().is_some() {
                return Err(Error::InvalidTransition(
                    "请先关闭模态窗口".into(),
                ));
            }
            ui.navigate_agent(if id.ends_with("previous") { -1 } else { 1 });
        }
        "ui.mail.toggle" => crate::render::content::mail::toggle(ui, args)?,
        "ui.mail.open" => crate::render::content::mail::open(ui)?,
        "ui.mail.previous" => crate::render::content::mail::page(ui, true)?,
        "ui.mail.next" => crate::render::content::mail::page(ui, false)?,
        "ui.tool.details" => {
            let reference = tool_reference(args)?;
            let belongs = ui.focused_agent().is_some_and(|agent| {
                crate::components::history_pages::detail::matches_visible(
                    ui, agent, &reference,
                ) || ui.snapshot.tools.iter().any(|source| {
                    source.run == reference.run
                        && source.id == reference.call
                        && source.agent == agent
                })
            });
            if !belongs {
                return Err(Error::InvalidArguments(
                    "该工具调用不属于当前agent".into(),
                ));
            }
            ui.open_detail_for(BufferKind::Tools, false, Some(reference))?;
        }
        "ui.detail.tools"
        | "ui.detail.diff"
        | "ui.detail.summary"
        | "ui.detail.prompt"
        | "ui.detail.palette"
        | "ui.detail.modal_inbox" => {
            ui.open_detail(
                match id {
                    "ui.detail.tools" => BufferKind::Tools,
                    "ui.detail.diff" => BufferKind::Diff,
                    "ui.detail.summary" => BufferKind::Summary,
                    "ui.detail.prompt" => BufferKind::Prompt,
                    "ui.detail.modal_inbox" => BufferKind::Inbox,
                    _ => BufferKind::Palette,
                },
                id.ends_with("modal_inbox"),
            )?;
        }
        "ui.scroll.page_up" => ui.scroll_page(-10),
        "ui.scroll.page_down" => ui.scroll_page(10),
        "ui.scroll.top" | "ui.scroll.bottom" => {
            if !crate::components::history_pages::action(ui, id) {
                let delta = if id == "ui.scroll.top" {
                    i32::MIN
                } else {
                    i32::MAX
                };
                ui.scroll_focused(delta);
            }
        }
        "ui.scroll" => ui.scroll_focused(
            args.get("lines")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| {
                    Error::InvalidArguments("scroll.lines必须为整数".into())
                })?
                .clamp(-10000, 10000) as i32,
        ),
        "ui.select.up" | "ui.select.down" => {
            let direction = if id.ends_with("up") { -1 } else { 1 };
            match ui.focused_kind() {
                Some(BufferKind::Agents) => ui.sidebar_move(direction)?,
                Some(BufferKind::Tasks | BufferKind::Inbox) => {
                    ui.navigate(direction)
                }
                Some(BufferKind::Extension | BufferKind::Buffers) => {
                    if let Some(window) = ui.desktop.focused() {
                        let buffer = ui
                            .desktop
                            .buffer(ui.desktop.window(window).unwrap().buffer)
                            .unwrap();
                        let len = buffer
                            .content
                            .items
                            .len()
                            .max(buffer.content.pages.len());
                        if len > 0 {
                            let view = ui.desktop.viewport_mut(window).unwrap();
                            view.selection = view
                                .selection
                                .saturating_add_signed(direction)
                                .min(len - 1);
                        } else {
                            ui.scroll_focused(direction as i32);
                        }
                    }
                }
                _ => ui.scroll_focused(direction as i32),
            }
        }
        "ui.command.start" => {
            ui.focus_editor()?;
            ui.insert_text("/");
        }
        "agent.task.create"
        | "agent.task.assign"
        | "agent.task.start"
        | "agent.task.dependencies"
        | "agent.task.split"
        | "agent.task.rework"
        | "agent.task.details" => {
            command = ui.task_control_action(id, args)?;
        }
        "agent.task.accept" | "agent.task.pause" | "agent.task.resume"
        | "agent.task.cancel" => {
            if let Some(task) = ui.task() {
                let (task, revision) = (task.id, task.revision);
                command = Some(match id {
                    "agent.task.accept" => Command::Accept { task, revision },
                    "agent.task.pause" => Command::Pause { task, revision },
                    "agent.task.resume" => Command::Resume { task, revision },
                    _ => Command::Cancel {
                        task,
                        revision,
                        cascade: true,
                    },
                });
            }
        }
        "agent.approval.allow" | "agent.approval.deny" => {
            if let Some(interaction) = ui.interaction() {
                use magumu_session_api::InteractionKind;
                let allow = id.ends_with("allow");
                let answer = match &interaction.kind {
                    InteractionKind::Approval { .. } => {
                        Some(if allow { "allow" } else { "deny" })
                    }
                    InteractionKind::Question { options, .. }
                        if options.len() == 3
                            && ["allow_once", "recheck", "deny"]
                                .iter()
                                .all(|value| {
                                    options.iter().any(|o| o == value)
                                }) =>
                    {
                        Some(if allow { "allow_once" } else { "deny" })
                    }
                    _ => None,
                };
                if let Some(answer) = answer {
                    command = Some(Command::Answer {
                        interaction: interaction.id,
                        answer: answer.into(),
                    });
                } else {
                    ui.notify(crate::notifications::Level::Info, format!(
                        "请使用 /answer {} 回答；选项见请求详情，y/n 未提交",
                        interaction.id,
                    ));
                }
            }
        }
        "candidate.up" | "candidate.down" => {
            let pane = ui.pane();
            let len = pane.completion.candidates(&pane.editor).len();
            pane.completion
                .navigate(if id.ends_with("up") { -1 } else { 1 }, len);
        }
        "candidate.accept" => {
            let pane = ui.pane();
            if pane.completion.requires_validation(&pane.editor) {
                return Ok(Outcome::AcceptCandidate);
            }
            pane.completion.accept(&mut pane.editor);
        }
        "candidate.submit" => {
            let pane = ui.pane();
            if pane.completion.intercept_enter(&pane.editor) {
                if pane.completion.requires_validation(&pane.editor) {
                    return Ok(Outcome::AcceptCandidate);
                }
                pane.completion.accept(&mut pane.editor);
            } else {
                return Ok(Outcome::Submit(pane.editor.take()));
            }
        }
        "candidate.dismiss" => {
            let pane = ui.pane();
            pane.completion.dismiss(&pane.editor);
        }
        "edit.insert" => {
            if ui.focused_editable() {
                ui.pane().editor.insert(
                    args.get("text").and_then(|v| v.as_str()).ok_or_else(
                        || {
                            Error::InvalidArguments(
                                "insert.text必须是字符串".into(),
                            )
                        },
                    )?,
                );
            }
        }
        "edit.submit" => {
            if ui.focused_editable() {
                if ui.focused_kind() == Some(BufferKind::Editor) {
                    return Ok(Outcome::Submit(ui.pane().editor.take()));
                }
                ui.pane().editor.insert("\n");
            }
        }
        "edit.remove_image" => {
            if !ui.focused_editable() {
                return Err(Error::InvalidTransition(
                    "当前Buffer不可编辑".into(),
                ));
            }
            ui.pane().cancel_attachment_read();
            ui.pane().attachments.pop();
            let count = ui.pane().attachments.len();
            ui.notify(
                crate::notifications::Level::Info,
                format!("附件草稿：{count}张"),
            );
        }
        "edit.paste_image" => {
            return Err(Error::InvalidTransition(
                "图片粘贴需要异步输入服务".into(),
            ));
        }
        "edit.external" => ui.request_external_editor(None)?,
        "role.external" => {
            let role =
                args.get("role").and_then(|v| v.as_str()).ok_or_else(|| {
                    Error::InvalidArguments("role.external.role".into())
                })?;
            ui.request_external_editor(Some(role))?;
        }
        "edit.newline" => {
            if ui.focused_editable() {
                ui.pane().editor.insert("\n");
            }
        }
        "edit.complete" => return Ok(Outcome::Complete),
        id if id.starts_with("edit.") => {
            if !ui.focused_editable() {
                return Err(Error::InvalidTransition(
                    "当前Buffer不可编辑".into(),
                ));
            }
            let editor = &mut ui.pane().editor;
            match id {
                "edit.backspace" => editor.backspace(),
                "edit.delete" => editor.delete(),
                "edit.left" => editor.left(),
                "edit.right" => editor.right(),
                "edit.home" => editor.home(),
                "edit.end" => editor.end(),
                "edit.up" => {
                    if editor.text.contains('\n') {
                        editor.vertical(false)
                    } else {
                        editor.previous()
                    }
                }
                "edit.down" => {
                    if editor.text.contains('\n') {
                        editor.vertical(true)
                    } else {
                        editor.next_history()
                    }
                }
                "edit.history.previous" => editor.previous(),
                "edit.history.next" => editor.next_history(),
                _ => return Err(Error::Unknown(format!("未知动作：{id}"))),
            }
        }
        id if id.starts_with("palette.") => {
            crate::command_panel::action(ui, id, args)?;
        }
        id if id.starts_with("buffers.") => {
            crate::workspace::buffers::action(ui, id, args)?
        }
        _ => return Err(Error::Unknown(format!("未知动作：{id}"))),
    }
    Ok(Outcome::Done(command.map(Box::new)))
}
