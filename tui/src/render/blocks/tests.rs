use super::*;
use crate::components::document::{
    Document, DocumentBlock, DocumentLine, DocumentSpan, DocumentStyle,
};
use ratatui::style::Color;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    widgets::{Paragraph, Widget},
};

fn card(input: &str) -> NativeBlock {
    NativeBlock {
        lines: vec![Line::raw(input.to_owned())].into(),
        card: Some((Style::default().bg(Color::Rgb(28, 44, 49)), 1)),
    }
}
#[test]
fn card_wraps_at_inner_width_and_fills_blank_rows_and_padding() {
    let block = card("中文abc👩‍💻xyz");
    for width in [1, 2, 3, 8, 15, 60] {
        let lines = layout_block(&block, width);
        let padding = 1u16.min(width.saturating_sub(1) / 2);
        let expected = wrap_card_line(&block.lines[0], (width - padding * 2) as usize).len() + 2;
        assert_eq!(lines.len(), expected);
        let area = Rect::new(0, 0, width, lines.len() as u16);
        let mut cells = Buffer::empty(area);
        Paragraph::new(lines).render(area, &mut cells);
        restore_wide_backgrounds(&mut cells);
        for y in 0..area.height {
            for x in 0..width {
                assert_eq!(
                    cells[(x, y)].bg,
                    Color::Rgb(28, 44, 49),
                    "width={width},x={x},y={y}"
                );
            }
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
    let json = r##"{"blocks":[{"kind":"card","lines":[{"spans":[{"text":"hello","style":{"foreground":"#76d7b4"}}]}],"style":{"background":"#1c2c31"}}]}"##;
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
                        foreground: Some("red".into()),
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
        native.blocks[0].lines[0].spans[0].style.fg,
        Some(Color::Red)
    );
}
