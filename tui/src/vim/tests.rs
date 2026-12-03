//! 常用子集、真实 Ui 动作路由与字素参考模型回归。
use super::*;
use crate::{AppBuffer, BufferKind, Ui, key_action, keymap};
use magumu_orchestration::Snapshot;
use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn ui(text: &str) -> Ui {
    let mut ui = Ui::empty(Snapshot::default());
    let mut content = AppBuffer::extension();
    content.kind = BufferKind::Editor;
    content.pane = Some(Default::default());
    let buffer = ui.desktop.create_buffer("vim", content);
    let tab = ui.desktop.create_tab("vim");
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    ui.desktop.select_tab(tab).unwrap();
    ui.focus_window(window).unwrap();
    let config = serde_json::from_value(serde_json::json!({
        "buffers":[{"buffer":"builtin.editor.0","mode":"vim"}]
    }))
    .unwrap();
    ui.configure_keymap(config).unwrap();
    ui.pane().editor.text = text.into();
    ui
}
pub(super) fn keys(ui: &mut Ui, names: &[&str]) {
    for key in names {
        key_action(ui, keymap::parse_key(key).unwrap()).unwrap();
    }
}
pub(super) fn text(ui: &mut Ui) -> String {
    ui.pane().editor.text.clone()
}

#[test]
fn table_driven_commands() {
    for (source, sequence, expected) in [
        ("hello world", vec!["d", "w"], "world"),
        ("hello world", vec!["2", "d", "w"], ""),
        ("one\ntwo\nthree", vec!["2", "d", "d"], "three"),
        ("one two", vec!["c", "w", "中", "Esc"], "中 two"),
        ("中e\u{301}👩‍💻", vec!["l", "x"], "中👩‍💻"),
        ("abc", vec!["v", "l", "d"], "c"),
        ("one\ntwo", vec!["V", "y", "p"], "one\none\ntwo"),
        ("abc", vec!["A", "中", "Esc"], "abc中"),
        ("abc", vec!["O", "中", "Esc"], "中\nabc"),
        ("abc", vec!["o", "中", "Esc"], "abc\n中"),
        ("abc", vec!["x", "."], "c"),
        ("abc", vec!["i", "中", "Esc", "l", "."], "中中abc"),
        ("abc", vec!["d", "d", "p"], "abc\n"),
    ] {
        let mut ui = ui(source);
        keys(&mut ui, &sequence);
        assert_eq!(text(&mut ui), expected, "{sequence:?}");
    }
}
#[test]
fn insert_transaction_undo_redo_and_literal_paste() {
    let mut ui = ui("abc");
    keys(&mut ui, &["i", "中", "e", "Esc", "u"]);
    assert_eq!(text(&mut ui), "abc");
    keys(&mut ui, &["Ctrl+r"]);
    assert_eq!(text(&mut ui), "中eabc");
    paste(&mut ui, "dd\n👩‍💻");
    assert!(text(&mut ui).contains("dd\n👩‍💻"));
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "中eabc");
}
#[test]
fn safety_submit_and_insert_enter() {
    let mut ui = ui("");
    keys(&mut ui, &["i", "a", "Enter", "b"]);
    assert_eq!(text(&mut ui), "a\nb");
    assert_eq!(status(&ui).trim(), "INSERT");
    keys(&mut ui, &["Ctrl+d"]);
    assert!(ui.quitting);
}
#[test]
fn window_modes_and_pending_revision() {
    use crate::framework::{Axis, SplitSize};
    let mut ui = ui("abc def");
    let first = ui.desktop.focused().unwrap();
    let second = ui
        .desktop
        .split(first, Axis::Vertical, SplitSize::Percent(50))
        .unwrap();
    keys(&mut ui, &["d"]);
    ui.focus_window(second).unwrap();
    keys(&mut ui, &["i", "中", "Esc"]);
    ui.focus_window(first).unwrap();
    keys(&mut ui, &["w"]);
    assert_eq!(text(&mut ui), "中abc def");
    assert_eq!(status(&ui).trim(), "NORMAL");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "abc def");
}
proptest! {
    #[test]
    fn grapheme_motion_delete_matches_reference(
        indices in prop::collection::vec(0usize..5, 0..40),
        operations in prop::collection::vec(0usize..3, 0..80),
    ) {
        let alphabet = ["a", "中", "e\u{301}", "👩‍💻", "🦀"];
        let mut model = indices.iter().map(|i| alphabet[*i].to_owned()).collect::<Vec<_>>();
        let mut ui = ui(&model.concat());
        let mut cursor = 0usize;
        for op in operations {
            match op {
                0 => { keys(&mut ui, &["h"]); cursor = cursor.saturating_sub(1); }
                1 => { keys(&mut ui, &["l"]); cursor = (cursor + 1).min(model.len().saturating_sub(1)); }
                _ => {
                    keys(&mut ui, &["x"]);
                    if !model.is_empty() { model.remove(cursor); }
                    cursor = cursor.min(model.len().saturating_sub(1));
                }
            }
            prop_assert_eq!(text(&mut ui), model.concat());
            let e = &ui.pane().editor;
            prop_assert_eq!(e.text[..e.cursor].graphemes(true).count(), cursor);
        }
    }
}
