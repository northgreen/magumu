//! 唯一按键解释入口：本地编译Keymap产生语义动作
//!
//! 安全入口先处理，随后按模态范围、Hydra、瞬态模式和局部规则解析。
//! 本模块只解析并更新Desktop输入状态，不在每个按键上查远端目录或创建组件Scope
use crate::{
    BufferKind, Ui,
    actions::Outcome,
    keymap::{Context, Resolution, Target},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_session_api::{Command, Result};
pub(crate) fn resolve(
    ui: &mut Ui,
    key: KeyEvent,
) -> Option<(String, serde_json::Value)> {
    crate::components::argument_completion::invalidate(ui);
    crate::commands::entities::refresh(ui);
    ui.sync_actions();
    if let Some(plan) = safety(ui, key) {
        ui.input_state.reset();
        return Some(plan);
    }
    if ui.project_review_key(key) {
        return None;
    }
    if ui.focused_kind() == Some(BufferKind::Agents)
        && ui.input_state.pending.is_empty()
        && ui.input_state.hydra.is_none()
        && let Some(plan) = sidebar_key(ui, key)
    {
        return Some(plan);
    }
    let plan = resolve_context(ui, key);
    if plan
        .as_ref()
        .is_none_or(|(action, _)| action != "ui.escape")
    {
        ui.stop_press = None;
    }
    plan
}
fn sidebar_key(ui: &Ui, key: KeyEvent) -> Option<(String, serde_json::Value)> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    let action = match key.code {
        KeyCode::Esc | KeyCode::Enter if ui.sidebar.searching => "sidebar.exit",
        KeyCode::Backspace if ui.sidebar.searching => "sidebar.backspace",
        KeyCode::Char(c) if ui.sidebar.searching => {
            return Some((
                "sidebar.insert".into(),
                serde_json::json!({"text":c.to_string()}),
            ));
        }
        KeyCode::Char('/') => "sidebar.search",
        KeyCode::Left if !ui.sidebar.searching => "ui.buffer.previous",
        KeyCode::Right if !ui.sidebar.searching => "ui.buffer.next",
        KeyCode::Enter => "sidebar.open",
        _ => return None,
    };
    Some((action.into(), serde_json::Value::Null))
}
pub(crate) fn safety(
    ui: &Ui,
    key: KeyEvent,
) -> Option<(String, serde_json::Value)> {
    // 安全入口也取自同一全局定义，先于瞬态前缀，不允许插件遮蔽
    let stroke = crate::keymap::key_name(key);
    if let Some(binding) = ui.keymaps.config.global.iter().find(|binding| {
        binding.keys == [stroke.clone()]
            && binding
                .action
                .as_deref()
                .is_some_and(|action| matches!(action, "ui.quit" | "ui.cancel"))
    }) {
        let action = binding.action.clone().unwrap();
        return Some((action, binding.args.clone()));
    }
    None
}
fn resolve_context(
    ui: &mut Ui,
    key: KeyEvent,
) -> Option<(String, serde_json::Value)> {
    let window = ui.desktop.focused()?;
    let view = ui.desktop.window(window)?;
    let buffer = view.buffer;
    let kind = ui.desktop.buffer(buffer)?.content.kind;
    let mode = ui.group_mode().unwrap_or(match kind {
        _ if crate::tool_inspection::focused(ui) => "buffers",
        BufferKind::Editor => "edit",
        BufferKind::Tasks => "tasks",
        BufferKind::Inbox => "inbox",
        BufferKind::Palette => "palette",
        BufferKind::Buffers => "buffers",
        _ if ui.focused_editable() => "edit",
        _ => "browse",
    });
    let key_name = ui
        .desktop
        .buffer(buffer)?
        .content
        .keymap_key
        .clone()
        .unwrap_or_else(|| {
            crate::components::content::buffer_key(
                kind,
                ui.desktop.buffer(buffer).unwrap().content.agent,
            )
        });
    let output_active = !ui.focused_editable()
        && ui.desktop.window(window).is_some_and(|view| {
            view.output_selection.mode != crate::framework::OutputMode::Browse
        });
    let transient = if output_active {
        Some("output_visual".into())
    } else if kind == BufferKind::Editor {
        let pending = crate::components::completion::pending(ui);
        let pane = ui.pane();
        (pending || !pane.completion.candidates(&pane.editor).is_empty())
            .then(|| "candidates".into())
    } else {
        None
    };
    let ctx = Context {
        editable: ui.focused_editable(),
        has_agent: ui.agent().is_some(),
        window: window.0,
        buffer: buffer.0,
        tab: ui.desktop.active_tab().map_or(0, |tab| tab.0),
        key: key_name,
        mode: mode.into(),
        transient,
        modal: ui.desktop.modal().is_some(),
    };
    let mode = ui.keymaps.mode(&ui.input_state, &ctx);
    let result = ui.keymaps.resolve(&mut ui.input_state, ctx, key);
    match result {
        Resolution::Cancelled(reason) => {
            ui.notify(crate::notifications::Level::Debug, reason);
            None
        }
        Resolution::Target(Target::Action(mut action, args)) => {
            if action == "palette.submit" && crate::command_panel::is_panel(ui)
            {
                return match crate::command_panel::selected(ui) {
                    Ok(plan) => Some(plan),
                    Err(error) => {
                        crate::command_panel::notify_action_failure(ui, &error);
                        None
                    }
                };
            }
            if action == "candidate.submit"
                && !crate::components::completion::pending(ui)
            {
                let pane = ui.pane();
                if !pane.completion.intercept_enter(&pane.editor) {
                    action = "edit.submit".into();
                }
            }
            // 候选等待共用瞬态键位；先处理语义，再交给 Vim 编辑策略。
            if action == "candidate.dismiss" {
                crate::components::completion::dismiss(ui);
            }
            if crate::components::completion::defer_key(ui, &action, key) {
                return None;
            }
            if crate::vim::route(ui, key, Some(&action)) {
                let key = crate::components::editor::semantic_event(
                    &action, &args, key,
                )
                .unwrap_or(key);
                return Some((
                    "edit.vim".into(),
                    serde_json::json!({"key": crate::keymap::key_name(key)}),
                ));
            }
            if let Some(reason) = ui.unavailable_actions.get(&action) {
                ui.notify(crate::notifications::Level::Warning, reason.clone());
                ui.input_state.cancel();
                return None;
            }
            if let Some(hint) = ui.keymaps.hint(&ui.input_state) {
                ui.notify(crate::notifications::Level::Debug, hint);
            }
            Some((action, args))
        }
        Resolution::Target(_) | Resolution::Consumed => {
            ui.notify(
                crate::notifications::Level::Debug,
                ui.keymaps
                    .hint(&ui.input_state)
                    .unwrap_or_else(|| format!("模式：{mode}")),
            );
            None
        }
        Resolution::Pending(hint) => {
            ui.notify(crate::notifications::Level::Debug, hint);
            None
        }
        Resolution::Unbound => {
            if crate::vim::route(ui, key, None) {
                return Some((
                    "edit.vim".into(),
                    serde_json::json!({"key": crate::keymap::key_name(key)}),
                ));
            }
            if let KeyCode::Char(character) = key.code
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                match ui.keymaps.input(&mode) {
                    crate::keymap::InputBehavior::Text => Some((
                        "edit.insert".into(),
                        serde_json::json!({"text":character.to_string()}),
                    )),
                    crate::keymap::InputBehavior::Palette => Some((
                        if mode == "keymap" {
                            "keymap.insert"
                        } else if mode == "buffers" {
                            "buffers.insert"
                        } else {
                            "palette.insert"
                        }
                        .into(),
                        serde_json::json!({"text":character.to_string()}),
                    )),
                    _ => None,
                }
            } else {
                None
            }
        }
    }
}
/// 本地解析并执行语义键位；返回待协调器确认的命令，不直接提交业务Snapshot
///
/// 全局安全入口先行处理，随后遵循模态和焦点；动作参数/转换错误保持显式Result
pub fn key_action(ui: &mut Ui, key: KeyEvent) -> Result<Option<Command>> {
    let Some((action, args)) = resolve(ui, key) else {
        return Ok(None);
    };
    match crate::actions::execute(ui, &action, &args)? {
        Outcome::Done(command) => Ok(command.map(|command| *command)),
        Outcome::Submit(text) => ui.command(text),
        Outcome::Complete => Ok(None),
        Outcome::AcceptCandidate => {
            Err(magumu_session_api::Error::InvalidTransition(
                "异步候选需通过DesktopSession接受".into(),
            ))
        }
    }
}

#[cfg(test)]
mod run_control_tests {
    use super::*;
    use magumu_session_api::*;

    fn active() -> Ui {
        let mut snapshot = Snapshot::default();
        snapshot.agents.insert(
            1,
            Agent {
                id: 1,
                name: "fixture".into(),
                role: "reviewer".into(),
                model: "fixture".into(),
                workspace: std::env::temp_dir(),
                session: 2,
                current: Some(3),
                queue: vec![],
                revision: 0,
                enabled: true,
                backend: None,
            },
        );
        snapshot.sessions.insert(
            2,
            Session {
                id: 2,
                recovery: Default::default(),
                messages: vec![],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
        snapshot.tasks.insert(
            3,
            Task {
                budget: Default::default(),
                usage: Default::default(),
                completion: None,
                acceptance: String::new(),
                parent: None,
                dependencies: vec![],
                execution: magumu_session_api::Execution {
                    id: 3,
                    title: "fixture".into(),
                    assigned: Some(1),
                    state: TaskState::Running,
                    revision: 0,
                    lease: 1,
                    attempts: vec![4],
                    result: None,
                    error: None,
                    authority: None,
                    ceiling: None,
                    handoff_ceilings: Default::default(),
                    blocks: vec![],
                },
            },
        );
        let mut ui = Ui::new(snapshot);
        ui.focus_editor().unwrap();
        ui
    }
    fn esc(ui: &mut Ui) -> Option<Command> {
        key_action(ui, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).unwrap()
    }
    #[test]
    fn double_escape_escalates_only_for_same_run_and_consecutive_action() {
        let mut ui = active();
        assert!(matches!(
            esc(&mut ui),
            Some(Command::StopCurrent { force: false, .. })
        ));
        assert!(matches!(
            esc(&mut ui),
            Some(Command::StopCurrent { force: true, .. })
        ));
        key_action(
            &mut ui,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        )
        .unwrap();
        assert!(matches!(
            esc(&mut ui),
            Some(Command::StopCurrent { force: false, .. })
        ));
        ui.stop_press = Some((
            4,
            std::time::Instant::now() - std::time::Duration::from_secs(2),
        ));
        assert!(matches!(
            esc(&mut ui),
            Some(Command::StopCurrent { force: false, .. })
        ));
    }
    #[test]
    fn clear_command_preserves_editor_draft() {
        let mut ui = active();
        ui.insert_text("draft remains");
        assert!(matches!(
            ui.command("/clear".into()).unwrap(),
            Some(Command::ClearSession { agent: 1 })
        ));
        assert_eq!(ui.pane().editor.text, "draft remains");
    }
    #[test]
    fn escalation_settings_have_strict_boundaries() {
        for value in ["0", "10001", "-1", "1.5", "true"] {
            assert!(
                crate::Bindings::parse(&format!(
                    "{{\"stop_escalation_ms\":{value}}}"
                ))
                .is_err()
            );
        }
        assert!(
            crate::Bindings::parse("{\"stop_escalation_ms\":1000}").is_ok()
        );
    }
}
