//! 将已接受候选的实际编辑记录为相对字素操作，dot无需重查候选目录。
use super::{Input, Mode, paint};
use crate::{
    Ui,
    framework::{BufferId, WindowId},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn applied(
    ui: &mut Ui,
    before: &Option<(WindowId, BufferId, String)>,
) {
    let Some((window, buffer, old)) = before else {
        return;
    };
    let Some(view) = ui.desktop.window(*window) else {
        return;
    };
    let cursor = paint::boundary(old, view.viewport.cursor);
    let Some(pane) = ui
        .desktop
        .buffer(*buffer)
        .and_then(|b| b.content.pane.as_ref())
    else {
        return;
    };
    let new = &pane.editor.text;
    if old == new {
        return;
    }
    let common = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix = paint::boundary(old, common.min(cursor))
        .min(paint::boundary(new, common.min(cursor)));
    let mut suffix = old[prefix..]
        .bytes()
        .rev()
        .zip(new[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(old.len() - cursor);
    while suffix > 0
        && (paint::boundary(old, old.len() - suffix) != old.len() - suffix
            || paint::boundary(new, new.len() - suffix) != new.len() - suffix)
    {
        suffix -= 1;
    }
    let edit = Input::Completed {
        left: old[prefix..cursor].graphemes(true).count(),
        right: old[cursor..old.len() - suffix].graphemes(true).count(),
        text: new[prefix..new.len() - suffix].into(),
    };
    let state = ui.vim_views.entry((*window, *buffer)).or_default();
    if state.mode == Mode::Insert {
        state.recording.push(edit.clone());
        state.insert_keys.push(edit);
        state.changed = true;
    } else {
        state.last = vec![
            Input::Key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE)),
            edit,
            Input::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        ];
    }
}
/// 只执行候选已提交的相对修改；目录、revision复核仍由原候选服务负责。
pub(super) fn replay(
    editor: &mut crate::Editor,
    left: usize,
    right: usize,
    text: &str,
) {
    for _ in 0..left {
        editor.backspace();
    }
    for _ in 0..right {
        editor.delete();
    }
    editor.insert(text);
}
