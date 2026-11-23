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
use next_agent::{Command, Result};
pub(crate) fn resolve(ui: &mut Ui, key: KeyEvent) -> Option<(String, serde_json::Value)> {
    ui.sync_actions();
    if let Some(plan) = safety(ui, key) {
        ui.input_state.reset();
        return Some(plan);
    }
    resolve_context(ui, key)
}
pub(crate) fn safety(ui: &Ui, key: KeyEvent) -> Option<(String, serde_json::Value)> {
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
fn resolve_context(ui: &mut Ui, key: KeyEvent) -> Option<(String, serde_json::Value)> {
    let window = ui.desktop.focused()?;
    let view = ui.desktop.window(window)?;
    let buffer = view.buffer;
    let kind = ui.desktop.buffer(buffer)?.content.kind;
    let mode = match kind {
        BufferKind::Editor => "edit",
        BufferKind::Tasks => "tasks",
        BufferKind::Inbox => "inbox",
        BufferKind::Palette => "palette",
        _ if ui.focused_editable() => "edit",
        _ => "browse",
    };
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
    let transient = if kind == BufferKind::Editor {
        let pane = ui.pane();
        (!pane.completion.candidates(&pane.editor).is_empty()).then(|| "candidates".into())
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
            ui.message = reason;
            None
        }
        Resolution::Target(Target::Action(action, args)) => {
            if let Some(reason) = ui.unavailable_actions.get(&action) {
                ui.message = reason.clone();
                ui.input_state.cancel();
                return None;
            }
            if let Some(hint) = ui.keymaps.hint(&ui.input_state) {
                ui.message = hint;
            }
            Some((action, args))
        }
        Resolution::Target(_) | Resolution::Consumed => {
            ui.message = ui
                .keymaps
                .hint(&ui.input_state)
                .unwrap_or_else(|| format!("模式：{mode}"));
            None
        }
        Resolution::Pending(hint) => {
            ui.message = hint;
            None
        }
        Resolution::Unbound => {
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
                        "palette.insert".into(),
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
        Outcome::Done(command) => Ok(command),
        Outcome::Submit(text) => ui.command(text),
        Outcome::Complete => {
            complete_file(ui);
            Ok(None)
        }
    }
}
fn complete_file(ui: &mut Ui) {
    let text = ui.pane().editor.text.clone();
    let Some(prefix) = text
        .split_whitespace()
        .last()
        .and_then(|word| word.strip_prefix('@'))
    else {
        return;
    };
    let Some(agent) = ui.agent() else { return };
    let relative = std::path::Path::new(prefix);
    let parent = relative
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let Ok(path) = next_agent::resolve(&agent.workspace, &parent.to_string_lossy(), false) else {
        return;
    };
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    let mut names = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(name.as_ref())
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    if let Some(found) = names.first() {
        let replacement = parent.join(found).to_string_lossy().into_owned();
        let cut = text.len() - prefix.len();
        ui.pane().editor.text = format!("{}{}", &text[..cut], replacement);
        ui.pane().editor.cursor = ui.pane().editor.text.len();
    }
}
