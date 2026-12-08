//! 检查卡片及表格的真实行数、语义样式和字素边界
use super::*;
use crate::components::document::DocumentExt;
use crate::components::document::{
    Document, DocumentBlock, DocumentLine, DocumentSpan, DocumentStyle,
};
use ratatui::layout::Rect;
use ratatui::style::Color;

fn card(input: &str) -> NativeBlock {
    NativeBlock {
        lines: vec![Line::raw(input.to_owned())].into(),
        card: Some((Style::group("user.surface"), 1)),
        ..Default::default()
    }
}
#[test]
fn embedded_card_newlines_are_padded_and_counted_as_real_rows() {
    let lines = layout_block(&card("first\nsecond"), 12);
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[1].to_string(), " first      ");
    assert_eq!(lines[2].to_string(), " second     ");
}
#[test]
fn card_and_table_tabs_expand_without_losing_following_wide_text() {
    let source = Line::raw("a\t界\tZ");
    for width in 2..20 {
        let rows = wrap_card_line(&source, width);
        assert!(rows.iter().all(|row| {
            row.iter().map(|span| span.content.width()).sum::<usize>() <= width
        }));
        let rendered = rows
            .iter()
            .flatten()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(rendered.replace(' ', ""), "a界Z");
        assert!(!rendered.contains('\t'));
    }
    assert_eq!(source.to_string(), "a\t界\tZ");
}
#[test]
fn card_and_table_adapters_do_not_split_graphemes_at_semantic_style_boundaries()
{
    let line = Line::from(vec![
        Span::styled("👩", Style::group("ui.accent")),
        Span::styled("‍💻中文", Style::group("ui.muted")),
    ]);
    let rows = wrap_card_line(&line, 2);
    assert_eq!(
        rows[0]
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>(),
        "👩‍💻"
    );
    assert_eq!(rows.len(), 3);
}
#[test]
fn card_wraps_at_inner_width_and_fills_blank_rows_and_padding() {
    let block = card("中文abc👩‍💻xyz");
    let theme = crate::components::theme_provider::default_theme()
        .compile(0)
        .unwrap();
    let expected_background = theme
        .style("user.surface")
        .bg
        .expect("user.surface必须声明背景");
    for width in [1, 2, 3, 8, 15, 60] {
        let lines = layout_block(&block, width);
        let padding = 1u16.min(width.saturating_sub(1) / 2);
        let expected =
            wrap_card_line(&block.lines[0], (width - padding * 2) as usize)
                .len()
                + 2;
        assert_eq!(lines.len(), expected);
        let area = Rect::new(0, 0, width, lines.len() as u16);
        let mut layout = crate::render::wrapped::WrappedLines::default();
        layout.update(1, width, &lines).unwrap();
        let cells = layout.paint(area, 0, 0, &theme);
        for y in 0..area.height {
            for x in 0..width {
                assert_eq!(
                    cells[(x, y)].bg,
                    expected_background,
                    "width={width},x={x},y={y}"
                );
            }
        }
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn card_background_follows_injected_semantic_group(
        red in 0u8..=255,
        green in 0u8..=255,
        blue in 0u8..=255,
        user_surface in proptest::bool::ANY,
        width in 1u16..=64,
    ) {
        use crate::scene::highlight::{Assignment, Theme};

        let (group, other_group) = if user_surface {
            ("user.surface", "tool.surface")
        } else {
            ("tool.surface", "user.surface")
        };
        let expected_background = Color::Rgb(red, green, blue);
        let mut theme = Theme::default();
        // 两组使用不同背景，捕获误用另一语义组的情况。
        for (name, r) in [(group, red), (other_group, red ^ 0xff)] {
            theme.groups.insert(name.into(), Assignment::Style {
                foreground: None,
                background: Some(format!("#{r:02x}{green:02x}{blue:02x}")),
                add: vec![],
                remove: vec![],
            });
        }
        let theme = theme.compile(0).unwrap();
        let source = "中文abc👩‍💻xyz";
        let block = NativeBlock {
            card: Some((Style::group(group), 1)),
            ..card(source)
        };
        let lines = layout_block(&block, width);
        proptest::prop_assert!(
            lines.iter().all(|line| line.width() <= width as usize)
        );
        let mut layout = crate::render::wrapped::WrappedLines::default();
        layout.update(1, width, &lines).unwrap();
        let area = Rect::new(0, 0, width, lines.len() as u16);
        let cells = layout.paint(area, 0, 0, &theme);
        for y in 0..area.height {
            for x in 0..width {
                proptest::prop_assert_eq!(
                    cells[(x, y)].bg,
                    expected_background,
                    "group={},width={},x={},y={}", group, width, x, y
                );
            }
        }
        let padding = 1u16.min(width.saturating_sub(1) / 2);
        if width - padding * 2 >= 2 {
            let rendered = cells.content.iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            proptest::prop_assert_eq!(rendered.replace(' ', ""), source);
        }
    }
}
#[test]
fn block_cache_reuses_revision_and_replaces_only_changed_suffix() {
    let mut layout = BlockLayout::default();
    let blocks = vec![card("fixed"), card("stream")];
    let first = layout.update(1, 20, &blocks);
    assert!(Arc::ptr_eq(&first, &layout.update(1, 20, &blocks)));
    let mut changed = blocks;
    changed[1] = card("new tail");
    let output = layout.update(2, 20, &changed);
    assert!(Arc::ptr_eq(&first[1], &output[1]));
    assert!(!Arc::ptr_eq(
        &first[first.len() - 2],
        &output[output.len() - 2]
    ));
    assert_eq!(&output[..3], &first[..3]);
    assert!(
        output
            .iter()
            .any(|line| line.to_string().contains("new tail"))
    );
    let empty = layout.update(3, 20, &[]);
    assert!(empty.is_empty());
}
#[test]
fn block_document_rejects_mixed_formats_and_bad_styles() {
    let json = concat!(
        r#"{"blocks":[{"kind":"card","lines":[{"spans":[{"text":"hello","#,
        r#""style":{"groups":["ui.accent"]}}]}],"#,
        r#""style":{"groups":["user.surface"]}}]}"#,
    );
    let mut document: Document = serde_json::from_str(json).unwrap();
    document.check_payload().unwrap();
    let native = document.clone().native().unwrap();
    assert_eq!(native.blocks.len(), 1);
    document.lines.push(DocumentLine::default());
    assert!(document.native().is_err());
    let mut document: Document = serde_json::from_str(json).unwrap();
    if let DocumentBlock::Card { style, .. } = &mut document.blocks[0] {
        style.background = Some("not-a-color".into());
    }
    assert!(document.native().is_err());
}
#[test]
fn block_text_sanitizes_escape_sequences_without_losing_styles() {
    let document = Document {
        blocks: vec![DocumentBlock::Text {
            lines: vec![DocumentLine {
                spans: vec![DocumentSpan {
                    text: "\u{1b}[2Jsafe".into(),
                    style: DocumentStyle {
                        groups: vec!["diagnostic.error".into()],
                        ..Default::default()
                    },
                }],
                ..Default::default()
            }],
        }],
        ..Default::default()
    };
    let native = document.native().unwrap();
    assert_eq!(native.blocks[0].lines[0].to_string(), "�[2Jsafe");
    assert_eq!(
        native.blocks[0].lines[0].spans[0].style.groups.as_ref(),
        &vec!["diagnostic.error".to_string()]
    );
}

#[test]
fn tables_wrap_columns_and_fall_back_to_fields_without_losing_cells() {
    let table = crate::components::document::NativeTable {
        headings: vec![Line::raw("名称"), Line::raw("value")],
        rows: vec![vec![
            Line::raw("中文👩‍💻"),
            Line::raw("alpha beta gamma").alignment(Alignment::Right),
        ]],
    };
    let block = NativeBlock {
        table: Some(Arc::new(table)),
        ..Default::default()
    };
    for width in [2, 8, 14, 24, 80] {
        let lines = layout_block(&block, width);
        assert!(
            lines.iter().all(|line| line.width() <= width as usize),
            "width={width}: {lines:?}"
        );
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("");
        let text = text
            .chars()
            .filter(|c| {
                !c.is_whitespace()
                    && *c != '│'
                    && *c != '─'
                    && *c != '┼'
                    && *c != ':'
            })
            .collect::<String>();
        for value in ["名称", "value", "中文👩‍💻", "alphabetagamma"]
        {
            assert!(text.contains(value), "{width}: {text}");
        }
        if width < 9 {
            assert!(lines.iter().any(|line| line.to_string().contains(':')));
        }
    }
}
#[test]
fn nested_cards_keep_one_outer_background_and_validate_all_descendants() {
    let mut document: Document = serde_json::from_value(serde_json::json!({
        "blocks": [{
            "kind": "card",
            "lines": [{"spans": [{"text": "header"}]}],
            "blocks": [{
                "kind": "table",
                "headings": [{"spans": [{"text": "field"}]}],
                "rows": [[{"spans": [{"text": "VALUE"}]}]]
            }],
            "style": {"groups": ["tool.surface"]}
        }]
    }))
    .unwrap();
    let native = document.clone().native().unwrap();
    let lines = layout_block(&native.blocks[0], 20);
    let mut layout = crate::render::wrapped::WrappedLines::default();
    layout.update(1, 20, &lines).unwrap();
    let theme = crate::components::theme_provider::default_theme()
        .compile(0)
        .unwrap();
    let expected_background = theme
        .style("tool.surface")
        .bg
        .expect("tool.surface必须声明背景");
    let cells =
        layout.paint(Rect::new(0, 0, 20, lines.len() as u16), 0, 0, &theme);
    assert!(
        cells
            .content
            .iter()
            .all(|cell| cell.bg == expected_background)
    );
    if let DocumentBlock::Card { blocks, .. } = &mut document.blocks[0]
        && let DocumentBlock::Table { rows, .. } = &mut blocks[0]
    {
        rows[0].clear();
    }
    assert!(document.native().is_err(), "嵌套表格也必须经过严格形状校验");
    let mut block = serde_json::json!({"kind":"text","lines":[]});
    for _ in 0..8 {
        block = serde_json::json!({"kind":"card","blocks":[block]});
    }
    let deep: Document =
        serde_json::from_value(serde_json::json!({"blocks":[block]})).unwrap();
    assert!(deep.native().is_err());
    for (columns, rows) in [(33, 1), (1, 4097)] {
        let heading = serde_json::json!({"spans":[{"text":"cell"}]});
        let table = serde_json::json!({
            "kind": "table",
            "headings": vec![heading.clone(); columns],
            "rows": vec![vec![heading; columns]; rows],
        });
        let document: Document =
            serde_json::from_value(serde_json::json!({"blocks":[table]}))
                .unwrap();
        assert!(document.native().is_err(), "columns={columns}, rows={rows}");
    }
}
