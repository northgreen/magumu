//! UI 接线：策略只经语义动作进入，共享编辑传播沿原 revision 提交路径。
use super::{Mode, State};
use crate::{
    Ui,
    actions::Outcome,
    framework::{BufferId, WindowId},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_agent::{Error, Result};

pub(crate) fn enabled(ui: &Ui) -> bool {
    ui.focused_editable() && !ui.external_editor && ui.active_mode() == "vim"
}
fn target(ui: &Ui) -> Option<(WindowId, BufferId)> {
    let id = ui.desktop.focused()?;
    Some((id, ui.desktop.window(id)?.buffer))
}
pub(crate) fn status(ui: &Ui) -> String {
    if !enabled(ui) {
        return ui.active_mode();
    }
    target(ui)
        .and_then(|id| ui.vim_views.get(&id))
        .map_or_else(|| "NORMAL".into(), State::status)
}
/// 统一按键解析先处理安全入口、Hydra 和候选；普通编辑键才转给策略。
pub(crate) fn route(ui: &Ui, key: KeyEvent, action: Option<&str>) -> bool {
    if !enabled(ui) {
        return false;
    }
    if action.is_some_and(|a| a.starts_with("candidate.")) {
        return false;
    }
    if key.code == KeyCode::Char('r') && key.modifiers == KeyModifiers::CONTROL {
        return action.is_none();
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    action.is_none_or(|a| a == "ui.escape" || a.starts_with("edit."))
}
pub(crate) fn key(ui: &mut Ui, args: &serde_json::Value) -> Result<Outcome> {
    if !enabled(ui) {
        return Err(Error::InvalidTransition("当前窗口未启用Vim策略".into()));
    }
    let key = args
        .get("key")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Error::InvalidArguments("vim.key必须是规范按键名称".into()))?;
    let event = crate::keymap::parse_key(key)?;
    let id = target(ui).unwrap();
    let revision = ui.desktop.buffer(id.1).unwrap().revision;
    let mut state = ui.vim_views.remove(&id).unwrap_or_default();
    if state.revision != revision {
        // 其他窗口或外置操作改变正文后，旧选区与半截 operator 明确失效。
        state.reset_pending();
        state.recording.clear();
        if matches!(state.mode, Mode::Visual | Mode::VisualLine) {
            state.mode = Mode::Normal;
        }
    }
    let pane = ui.pane();
    let submit = state.feed(&mut pane.editor, &mut pane.undo, event);
    ui.vim_views.insert(id, state);
    if submit {
        ui.pane().undo.split();
        return Ok(Outcome::Submit(ui.pane().editor.take()));
    }
    Ok(Outcome::Done(None))
}
pub(crate) fn paste(ui: &mut Ui, text: &str) {
    let Some(id) = target(ui) else {
        return;
    };
    let mut state = ui.vim_views.remove(&id).unwrap_or_default();
    let before = ui.edit_before();
    let pane = ui.pane();
    state.paste(&mut pane.editor, &mut pane.undo, text);
    ui.vim_views.insert(id, state);
    ui.edit_after(before);
    ui.pane().undo.split();
}
pub(crate) fn record(ui: &mut Ui, window: WindowId, buffer: BufferId, before: String) {
    let cursor = ui.desktop.window(window).map_or(0, |w| w.viewport.cursor);
    let insert = ui
        .vim_views
        .get(&(window, buffer))
        .is_some_and(|s| s.mode == Mode::Insert);
    if let Some(pane) = ui
        .desktop
        .buffer_mut(buffer)
        .and_then(|b| b.content.pane.as_mut())
    {
        pane.undo.record(before, cursor, window, insert);
    }
}
pub(crate) fn updated(ui: &mut Ui, window: WindowId, buffer: BufferId) {
    if let Some(s) = ui.vim_views.get_mut(&(window, buffer)) {
        s.revision = ui.desktop.buffer(buffer).map_or(0, |b| b.revision);
    }
    ui.vim_views
        .retain(|(w, b), _| ui.desktop.window(*w).is_some_and(|v| v.buffer == *b));
}
