//! 撤销分组、计数重复、配置及可见字素选区的回归。
use super::tests::{keys, text, ui};
use super::*;
use crate::keymap;

#[test]
fn counts_line_boundaries_and_transactions() {
    for (source, sequence, expected) in [
        ("abc", vec!["3", "i", "中", "Esc"], "中中中abc"),
        ("abc", vec!["3", "i", "中", "Esc", "u"], "abc"),
        ("abcdef", vec!["2", "x", "3", "."], "f"),
        ("a b", vec!["c", "w", "中", "Esc"], "中 b"),
        ("one\ntwo", vec!["G", "d", "d"], "one"),
        ("one\ntwo", vec!["G", "c", "c", "中", "Esc"], "one\n中"),
        ("\nabc", vec!["a", "中", "Esc"], "中\nabc"),
        (
            "one\ntwo\nthree",
            vec!["2", "g", "g", "d", "d"],
            "one\nthree",
        ),
        ("abc def", vec!["d", "w", "u", "Ctrl+r", "u"], "abc def"),
        ("abc", vec!["o", "中", "Esc", "u"], "abc"),
    ] {
        let mut ui = ui(source);
        keys(&mut ui, &sequence);
        assert_eq!(text(&mut ui), expected, "{sequence:?}");
    }
}
#[test]
fn paste_inside_insert_is_its_own_transaction() {
    let mut ui = ui("abc");
    keys(&mut ui, &["i", "中"]);
    paste(&mut ui, "👩‍💻\n");
    keys(&mut ui, &["文", "Esc", "u"]);
    assert_eq!(text(&mut ui), "中👩‍💻\nabc");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "中abc");
    keys(&mut ui, &["u"]);
    assert_eq!(text(&mut ui), "abc");
}
#[test]
fn opt_in_and_schema_are_strict() {
    let mut ui = ui("abc");
    ui.configure_keymap(
        serde_json::from_value(serde_json::json!({
            "modes":{"edit":{"extends":["vim"]}}
        }))
        .unwrap(),
    )
    .unwrap();
    keys(&mut ui, &["x"]);
    assert_eq!(text(&mut ui), "bc");
    ui.configure_keymap(Default::default()).unwrap();
    keys(&mut ui, &["x"]);
    assert!(text(&mut ui).contains('x'));
    assert!(
        serde_json::from_value::<keymap::Config>(
            serde_json::json!({"vim":true})
        )
        .is_err()
    );
    let schema = crate::configuration::keymap_schema();
    assert_eq!(schema["additionalProperties"], false);
}
#[test]
fn visual_paint_marks_whole_graphemes_and_is_window_local() {
    use crate::framework::{Axis, SplitSize};
    let mut ui = ui("中e\u{301}👩‍💻\nlast");
    let first = ui.desktop.focused().unwrap();
    let second = ui
        .desktop
        .split(first, Axis::Vertical, SplitSize::Percent(50))
        .unwrap();
    keys(&mut ui, &["v", "l"]);
    let editor = ui.pane().editor.clone();
    let style = ratatui::style::Style::default()
        .add_modifier(ratatui::style::Modifier::REVERSED);
    let painted = paint::selected(&ui, first, &editor, 4, style).unwrap();
    let selected = painted
        .lines
        .iter()
        .flat_map(|l| &l.spans)
        .filter(|s| s.style == style)
        .map(|s| s.content.as_ref())
        .collect::<String>();
    assert_eq!(selected, "中e\u{301}");
    assert!(paint::selected(&ui, second, &editor, 4, style).is_none());
}
