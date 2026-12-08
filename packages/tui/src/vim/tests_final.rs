//! 绝对行计数、相乘计数和补全后dot的最终行为门禁。
use super::tests::{keys, text, ui};

#[test]
fn counted_absolute_line_operators_and_multiline_end() {
    for (sequence, expected) in [
        (vec!["3", "g", "g", "d", "2", "G"], "1\n4"),
        (vec!["3", "g", "g", "d", "2", "g", "g"], "1\n4"),
        (vec!["3", "g", "g", "2", "d", "G"], "1\n4"),
        (vec!["3", "g", "g", "d", "G"], "1\n2"),
        (vec!["d", "2", "$"], "\n3\n4"),
        (vec!["2", "d", "2", "d"], ""),
        (vec!["2", "d", "w"], "3\n4"),
    ] {
        let mut ui = ui("1\n2\n3\n4");
        keys(&mut ui, &sequence);
        assert_eq!(text(&mut ui), expected, "{sequence:?}");
        keys(&mut ui, &["u"]);
        assert_eq!(text(&mut ui), "1\n2\n3\n4");
    }
}
#[test]
fn multiplied_relative_motion_is_one_undo_transaction() {
    let source = (1..=10)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut ui = ui(&source);
    keys(&mut ui, &["2", "d", "3", "j"]);
    assert_eq!(text(&mut ui), "8\n9\n10");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), source);
    keys(&mut ui, &["Ctrl+r"]);
    assert_eq!(text(&mut ui), "8\n9\n10");
}
#[test]
fn canonical_completion_replays_with_dot_and_count_without_directory() {
    for query in [vec!["/", "h", "e"], vec!["/", "h", "l", "p"]] {
        let mut ui = ui("");
        ui.pane().completion.catalogue = crate::commands::builtins();
        keys(&mut ui, &["i"]);
        keys(&mut ui, &query);
        keys(&mut ui, &["Tab", "Esc"]);
        assert_eq!(text(&mut ui), "/help ");
        // 通过宿主编辑入口准备新行，保留刚完成的Vim修改记录。
        let window = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(window).unwrap().buffer;
        ui.replace_editor_text(buffer, "/help \n\n".into()).unwrap();
        ui.pane().completion.catalogue.clear();
        keys(&mut ui, &["G", "."]);
        assert_eq!(text(&mut ui), "/help \n\n/help ");
        keys(&mut ui, &["u"]);
        assert_eq!(text(&mut ui), "/help \n\n");
        keys(&mut ui, &["2", "."]);
        assert_eq!(text(&mut ui), "/help \n\n/help /help ");
        keys(&mut ui, &["u"]);
        assert_eq!(text(&mut ui), "/help \n\n");
    }
}
