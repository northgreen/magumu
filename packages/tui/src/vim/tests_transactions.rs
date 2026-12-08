//! 共享寄存器、补全/历史事务和跨行参考模型。
use super::{
    tests::{keys, text, ui},
    *,
};
use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

#[test]
fn shared_register_and_history_undo() {
    use crate::framework::{Axis, SplitSize};
    let mut ui = ui("中e\u{301}\n👩‍💻last");
    let first = ui.desktop.focused().unwrap();
    let second = ui
        .desktop
        .split(first, Axis::Vertical, SplitSize::Percent(50))
        .unwrap();
    keys(&mut ui, &["y", "y"]);
    ui.focus_window(second).unwrap();
    keys(&mut ui, &["G", "p"]);
    assert_eq!(text(&mut ui), "中e\u{301}\n👩‍💻last\n中e\u{301}\n");
    ui.focus_window(first).unwrap();
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "中e\u{301}\n👩‍💻last");
    ui.pane().editor.history.push("history".into());
    keys(&mut ui, &["Ctrl+p"]);
    assert_eq!(text(&mut ui), "history");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "中e\u{301}\n👩‍💻last");
    assert_eq!(ui.pane().editor.history, ["history"]);
}
#[test]
fn completion_and_insert_have_separate_undo_and_escape_layers() {
    let mut ui = ui("");
    ui.pane().completion.catalogue = crate::commands::builtins();
    keys(&mut ui, &["i", "/", "h", "e"]);
    keys(&mut ui, &["Esc"]);
    assert_eq!(status(&ui).trim(), "INSERT");
    keys(&mut ui, &["Esc"]);
    assert_eq!(status(&ui).trim(), "NORMAL");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "");
    keys(&mut ui, &["i", "/", "h", "e", "Tab"]);
    assert!(text(&mut ui).starts_with("/help"));
    keys(&mut ui, &["Esc", "u"]);
    assert_eq!(text(&mut ui), "/he");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "");
}
proptest! {
    #[test]
    fn multiline_insert_matches_reference(operations in prop::collection::vec(0usize..9, 0..120)) {
        let alphabet = ["a", "中", "e\u{301}", "👩‍💻", "\n"];
        let mut model: Vec<String> = vec![];
        let mut cursor = 0usize;
        let mut ui = ui("");
        keys(&mut ui, &["i"]);
        for op in operations {
            match op {
                0..=4 => {
                    paste(&mut ui, alphabet[op]);
                    model.insert(cursor, alphabet[op].into());
                    cursor += 1;
                }
                5 => { keys(&mut ui, &["Left"]); cursor = cursor.saturating_sub(1); }
                6 => { keys(&mut ui, &["Right"]); cursor = (cursor + 1).min(model.len()); }
                7 => {
                    keys(&mut ui, &["Backspace"]);
                    if cursor > 0 { cursor -= 1; model.remove(cursor); }
                }
                _ => {
                    keys(&mut ui, &["Delete"]);
                    if cursor < model.len() { model.remove(cursor); }
                }
            }
            prop_assert_eq!(text(&mut ui), model.concat());
            let editor = &ui.pane().editor;
            prop_assert_eq!(editor.text[..editor.cursor].graphemes(true).count(), cursor);
        }
    }
}
