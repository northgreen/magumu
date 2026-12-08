//! UI 接线：策略只经语义动作进入，共享编辑传播沿原 revision 提交路径。
use super::{Mode, State};
use crate::{
    Ui,
    actions::Outcome,
    framework::{BufferId, WindowId},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_session_api::{Error, Result};

pub(crate) fn enabled(ui: &Ui) -> bool {
    ui.focused_editable()
        && !ui.external_editor
        && (ui.active_mode() == "vim"
            || (ui.active_mode() == "edit"
                && ui
                    .keymaps
                    .config
                    .modes
                    .get("edit")
                    .is_some_and(|m| m.extends.iter().any(|p| p == "vim"))))
}
fn target(ui: &Ui) -> Option<(WindowId, BufferId)> {
    let id = ui.desktop.focused()?;
    Some((id, ui.desktop.window(id)?.buffer))
}
pub(crate) fn copied(ui: &mut Ui) {
    if let Some(id) = target(ui)
        && let Some(state) = ui.vim_views.get_mut(&id)
    {
        state.mode = Mode::Normal;
        state.reset_pending();
    }
    ui.notify(crate::notifications::Level::Info, "已复制到平台剪贴板");
}
pub(crate) fn status(ui: &Ui) -> String {
    if !enabled(ui) {
        return ui.active_mode();
    }
    target(ui)
        .and_then(|id| ui.vim_views.get(&id))
        .map_or_else(|| "NORMAL".into(), State::status)
}
pub(crate) fn changes_text(ui: &Ui, args: &serde_json::Value) -> bool {
    let state = target(ui).and_then(|id| ui.vim_views.get(&id));
    let key = args
        .get("key")
        .and_then(|v| v.as_str())
        .and_then(|key| crate::keymap::parse_key(key).ok());
    let Some(key) = key else {
        return false;
    };
    if state.is_some_and(|s| s.mode == Mode::Insert) {
        return !matches!(
            key.code,
            KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Home
                | KeyCode::End
        );
    }
    if state.is_some_and(|s| s.pending.is_some_and(|p| p.key != 'y')) {
        return true;
    }
    matches!(
        key.code,
        KeyCode::Enter
            | KeyCode::Delete
            | KeyCode::Char('x' | 'o' | 'O' | 'p' | 'P' | 'u' | 'r' | '.')
    ) || (state
        .is_some_and(|s| matches!(s.mode, Mode::Visual | Mode::VisualLine))
        && matches!(key.code, KeyCode::Char('d' | 'c')))
}
pub(crate) fn moved(ui: &mut Ui) {
    ui.save_cursor();
    if let Some((window, buffer)) = target(ui) {
        updated(ui, window, buffer);
    }
}
pub(crate) fn tracks(ui: &Ui, buffer: BufferId) -> bool {
    enabled(ui) || ui.vim_views.keys().any(|(_, id)| *id == buffer)
}
/// 统一按键解析先处理安全入口、Hydra 和候选；普通编辑键才转给策略。
pub(crate) fn route(ui: &Ui, key: KeyEvent, action: Option<&str>) -> bool {
    if !enabled(ui) {
        return false;
    }
    if key.code == KeyCode::Esc && action == Some("ui.escape") {
        return target(ui).and_then(|id| ui.vim_views.get(&id)).is_some_and(
            |state| {
                state.mode != Mode::Normal
                    || state.pending.is_some()
                    || state.count != 0
                    || state.goto
            },
        );
    }
    if action.is_some_and(|a| a.starts_with("candidate.")) {
        return false;
    }
    if action.is_some_and(|a| {
        matches!(
            a,
            "edit.copy"
                | "edit.paste"
                | "edit.complete"
                | "edit.paste_image"
                | "edit.remove_image"
                | "edit.history.previous"
                | "edit.history.next"
                | "edit.newline"
        )
    }) {
        return false;
    }
    if action == Some("edit.submit") && key.code != KeyCode::Enter {
        return false;
    }
    if key.code == KeyCode::Char('r') && key.modifiers == KeyModifiers::CONTROL
    {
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
        .ok_or_else(|| {
            Error::InvalidArguments("vim.key必须是规范按键名称".into())
        })?;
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
    pane.editor.cursor =
        super::paint::boundary(&pane.editor.text, pane.editor.cursor);
    // 寄存器权威属于Buffer；同步策略调用期间移动借出，返回立即归还。
    state.register = std::mem::take(&mut pane.vim_register.text);
    state.linewise = pane.vim_register.linewise;
    let submit = state.feed(&mut pane.editor, &mut pane.undo, event);
    pane.vim_register.text = std::mem::take(&mut state.register);
    pane.vim_register.linewise = state.linewise;
    state.linewise = false;
    let error = state.error.take();
    ui.vim_views.insert(id, state);
    if let Some(error) = error {
        return Err(Error::InvalidArguments(error));
    }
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
pub(crate) fn record(
    ui: &mut Ui,
    window: WindowId,
    buffer: BufferId,
    before: String,
) {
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
    if let Some(pane) = ui
        .desktop
        .buffer_mut(buffer)
        .and_then(|b| b.content.pane.as_mut())
    {
        pane.undo.completed();
    }
    if let Some(s) = ui.vim_views.get_mut(&(window, buffer)) {
        s.revision = ui.desktop.buffer(buffer).map_or(0, |b| b.revision);
        if s.mode != Mode::Insert
            && let Some(pane) = ui
                .desktop
                .buffer_mut(buffer)
                .and_then(|b| b.content.pane.as_mut())
        {
            pane.undo.split();
        }
    }
    ui.vim_views.retain(|(w, b), _| {
        ui.desktop.window(*w).is_some_and(|v| v.buffer == *b)
    });
}
