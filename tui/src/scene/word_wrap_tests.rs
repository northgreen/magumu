//! 字素宽度、来源行与样式跨Run回归；原始文本始终留在拥有型Run中。
use super::*;
use proptest::prelude::*;

fn run(text: &str) -> Run {
    Run {
        text: text.into(),
        highlight: None,
        groups: vec![],
    }
}
fn flattened(rows: &[TextRow]) -> String {
    rows.iter()
        .flat_map(|row| &row.fragments)
        .map(|fragment| fragment.text.as_str())
        .collect()
}

#[test]
fn wide_boundary_keeps_every_grapheme_and_absolute_source_line() {
    for width in 2..20 {
        let source = "a界Z👩‍💻é\u{301}🇨🇳".repeat(12);
        let runs = [run(&source), run("\n界aZ")];
        let actual = rows(&runs, width);
        assert!(actual.iter().all(|row| row.width <= width));
        assert_eq!(flattened(&actual), format!("{source}界aZ"));
        let first_lines = rows(&runs[..1], width).len();
        assert!(actual[..first_lines].iter().all(|row| row.source_line == 0));
        assert!(actual[first_lines..].iter().all(|row| row.source_line == 1));
    }
}

#[test]
fn tabs_expand_at_four_column_stops_and_one_column_uses_placeholder() {
    let runs = [run("a\t界\tZ")];
    assert_eq!(flattened(&rows(&runs, 20)), "a   界  Z");
    assert_eq!(flattened(&rows(&[run("界👩‍💻")], 1)), "��");
    assert_eq!(runs[0].text, "a\t界\tZ");
}

#[test]
fn cross_run_emoji_and_combining_marks_keep_first_grapheme_style() {
    let mut left = run("a👩");
    left.highlight = Some("left".into());
    let mut right = run("‍💻e\u{301}界");
    right.highlight = Some("right".into());
    let actual = rows(&[left, right], 2);
    assert!(actual.iter().all(|row| row.width <= 2));
    assert_eq!(flattened(&actual), "a👩‍💻e\u{301}界");
    assert_eq!(actual[1].fragments[0].highlight.as_deref(), Some("left"));
    assert_eq!(actual[2].fragments[0].highlight.as_deref(), Some("right"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn whitespace_tabs_and_newlines_also_fit_every_row(
        parts in prop::collection::vec(
            prop::sample::select(vec!["a", "界", "👩‍💻", " ", "\t", "\n"]),
            0..200,
        ),
        width in 1u16..80,
    ) {
        let source = parts.concat();
        let actual = rows(&[run(&source)], width);
        prop_assert!(actual.iter().all(|row| row.width <= width));
        prop_assert!(!flattened(&actual).contains('\t'));
        if width > 1 {
            let compact = |text: &str| text.chars()
                .filter(|ch| !ch.is_whitespace()).collect::<String>();
            prop_assert_eq!(compact(&flattened(&actual)), compact(&source));
        }
    }
    #[test]
    fn every_row_fits_and_non_whitespace_source_is_complete(
        parts in prop::collection::vec(
            prop::sample::select(vec!["a", "界", "👩‍💻", "🇨🇳", "e\u{301}"]),
            0..200,
        ),
        width in 2u16..80,
    ) {
        let source = parts.concat();
        let actual = rows(&[run(&source)], width);
        prop_assert!(actual.iter().all(|row| row.width <= width));
        prop_assert_eq!(flattened(&actual), source);
    }
}
