//! 宽列/窄字段共享源身份，复制读取逻辑 row；排版单元格单独验证。
use super::*;
use crate::scene::text::RawSource;
use crate::workspace::selection as output;
use crate::{AppBuffer, Ui, framework::*, render::wrapped::WrappedLines};
use ratatui::layout::Rect;

fn table() -> NativeTable {
    let mut heading = vec![Line::raw("名称"), Line::raw("值")];
    let mut row = vec![
        Line::from(vec![Span::raw("👩"), Span::raw("‍💻中文")]),
        Line::raw("  a\te\u{301}\n二行"),
    ];
    let raw: Arc<str> = concat!(
        "| 名称 | 值 |\n| --- | --- |\n",
        "| **👩‍💻中文** | `  a\té` 二行 |",
    )
    .into();
    let first_end = raw.find('\n').unwrap();
    let row_start = raw.rfind('\n').unwrap() + 1;
    for cell in &mut heading {
        cell.raw_source = Some(RawSource {
            text: raw.clone(),
            range: 0..first_end,
        });
    }
    for cell in &mut row {
        cell.raw_source = Some(RawSource {
            text: raw.clone(),
            range: row_start..raw.len(),
        });
    }
    NativeTable {
        headings: heading,
        rows: vec![row],
    }
}
fn projection(table: NativeTable, width: u16) -> (BlockLayout, WrappedLines) {
    let mut blocks = BlockLayout::default();
    let lines = blocks.update(
        1,
        width,
        &[NativeBlock {
            table: Some(Arc::new(table)),
            ..Default::default()
        }],
    );
    let mut wrapped = WrappedLines::default();
    wrapped.update_shared(1, width, &lines).unwrap();
    (blocks, wrapped)
}
#[test]
fn row_reading_and_markdown_raw_are_identical_across_widths() {
    for width in [1, 2, 5, 12, 15, 24, 80] {
        let (blocks, wrapped) = projection(table(), width);
        assert_eq!(blocks.sources.len(), 2, "width={width}");
        assert_eq!(blocks.source(0).unwrap().to_string(), "名称\t值");
        let row = blocks.source(1).unwrap();
        assert_eq!(row.to_string(), "👩‍💻中文\t  a\te\u{301}\n二行");
        let raw = row.raw_source.as_ref().unwrap();
        assert_eq!(
            &raw.text[raw.range.clone()],
            "| **👩‍💻中文** | `  a\té` 二行 |"
        );
        let mut seen = std::collections::BTreeSet::new();
        for display in blocks.lines.iter() {
            let rendered = display.to_string();
            let map = display.source_map.as_ref().unwrap();
            for (visual, source) in &map.ranges {
                let reading = blocks.source(map.line).unwrap().to_string();
                let actual = &rendered[visual.clone()];
                let expected = &reading[source.clone()];
                assert!(
                    actual == expected
                        || (actual == " " && expected == "\t")
                        || (actual == "�" && expected.width() > 1),
                    "width={width},actual={actual:?},source={expected:?}"
                );
            }
        }
        for screen in 0..wrapped.count() {
            for (point, _, _) in wrapped.source_cells(screen) {
                let source = blocks.source(point.line).unwrap().to_string();
                assert!(source.is_char_boundary(point.byte), "{point:?}");
                if point.line == 1 {
                    seen.insert(point.byte);
                }
            }
        }
        for (byte, glyph) in row.to_string().grapheme_indices(true) {
            if !glyph.chars().all(char::is_whitespace) {
                assert!(seen.contains(&byte), "width={width},glyph={glyph}");
            }
        }
    }
}
#[test]
fn decoration_has_no_mapping_and_right_alignment_keeps_original_bytes() {
    let mut input = table();
    input.rows[0][1].alignment = Some(Alignment::Right);
    let (blocks, wrapped) = projection(input, 80);
    let reading = blocks.source(1).unwrap().to_string();
    let mut points = vec![];
    for screen in 0..wrapped.count() {
        for (point, _, _) in wrapped.source_cells(screen) {
            if point.line == 1 {
                assert!(!reading[point.byte..].starts_with('│'));
                points.push(point.byte);
            }
        }
    }
    assert!(points.contains(&0));
    assert!(points.contains(&"👩‍💻中文\t  a\t".len()));
    let lines = blocks.lines.as_ref();
    let separator = lines
        .iter()
        .find(|line| line.to_string().contains('┼'))
        .unwrap();
    assert!(separator.source_map.as_ref().unwrap().ranges.is_empty());
}
fn fixture(width: u16) -> (Ui, WindowId, BufferId) {
    let mut ui = Ui::empty(magumu_orchestration::Snapshot::default());
    ui.last_area = Rect::new(0, 0, width + 2, 20);
    let tab = ui.desktop.create_tab("table");
    let mut content = AppBuffer::extension();
    content.blocks = vec![NativeBlock {
        table: Some(Arc::new(table())),
        ..Default::default()
    }];
    let buffer = ui.desktop.create_buffer("table", content);
    let window = ui.desktop.add_tiled(tab, buffer, true).unwrap();
    refresh(&mut ui, window, width);
    (ui, window, buffer)
}
fn refresh(ui: &mut Ui, window: WindowId, width: u16) {
    let view = ui.desktop.window(window).unwrap();
    let buffer = ui.desktop.buffer(view.buffer).unwrap();
    let mut blocks = BlockLayout::default();
    let lines = blocks.update(buffer.revision, width, &buffer.content.blocks);
    let mut wrapped = WrappedLines::default();
    wrapped
        .update_shared(buffer.revision, width, &lines)
        .unwrap();
    ui.wrap_cache
        .borrow_mut()
        .insert((buffer.id, width, 0), wrapped.into());
    ui.block_layouts
        .borrow_mut()
        .insert((buffer.id, width), blocks.into());
    output::reconcile(ui);
}
#[test]
fn visual_line_copy_resize_middle_edit_and_owner_retirement() {
    let (mut ui, window, buffer) = fixture(80);
    output::execute(&mut ui, "output.lines").unwrap();
    output::execute(&mut ui, "output.down").unwrap();
    let expected = "名称\t值\n👩‍💻中文\t  a\te\u{301}\n二行\n";
    assert_eq!(output::selected_text(&ui, window).unwrap(), expected);
    ui.last_area.width = 7;
    refresh(&mut ui, window, 5);
    assert!(output::valid(&ui, window));
    assert_eq!(output::selected_text(&ui, window).unwrap(), expected);
    ui.desktop
        .update_buffer(buffer, |content| {
            let source = table_mut(content);
            source.rows[0][0] = Line::raw("中段改写");
        })
        .unwrap();
    refresh(&mut ui, window, 5);
    assert!(!output::valid(&ui, window));
    output::execute(&mut ui, "output.lines").unwrap();
    ui.desktop.buffer_mut(buffer).unwrap().content.offline = true;
    output::reconcile(&mut ui);
    assert!(!output::valid(&ui, window));
    assert!(output::selected_text(&ui, window).is_err());
}
#[test]
fn empty_cells_and_empty_tables_have_stable_source_rows() {
    for width in [1, 10, 80] {
        let input = NativeTable {
            headings: vec![Line::raw("A"), Line::raw("B")],
            rows: vec![vec![Line::raw(""), Line::raw("e\u{301}")]],
        };
        let (blocks, wrapped) = projection(input, width);
        assert_eq!(blocks.source(1).unwrap().to_string(), "\te\u{301}");
        assert!(
            (0..wrapped.count())
                .flat_map(|row| wrapped.source_cells(row))
                .any(|(point, _, _)| point == SourcePoint { line: 1, byte: 1 })
        );
        let (blocks, _) = projection(
            NativeTable {
                headings: vec![Line::raw("A"), Line::raw("B")],
                rows: vec![],
            },
            width,
        );
        assert_eq!(blocks.sources.len(), 1);
    }
}
#[test]
fn mapped_card_tabs_placeholders_and_nested_padding_keep_whole_graphemes() {
    let source = "👩‍💻\te\u{301}中文";
    for width in [1, 2, 3, 5, 80] {
        let mut sources = vec![];
        let output = selection::layout(
            &NativeBlock {
                card: Some((Style::default(), 1)),
                children: vec![NativeBlock {
                    card: Some((Style::default(), 1)),
                    lines: vec![Line::raw(source)].into(),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            },
            width,
            &mut sources,
        );
        let mut wrapped = WrappedLines::default();
        wrapped.update(1, width, &output).unwrap();
        let cells =
            (0..wrapped.count()).flat_map(|row| wrapped.source_cells(row));
        for (point, _, _) in cells {
            assert_eq!(point.line, 0);
            let boundary =
                source.grapheme_indices(true).any(|(i, _)| i == point.byte);
            assert!(boundary);
        }
    }
}
#[test]
fn selected_table_middle_row_edit_invalidates_unchanged_endpoints() {
    let (mut ui, window, buffer) = fixture(80);
    ui.desktop
        .update_buffer(buffer, |content| {
            let source = table_mut(content);
            source
                .rows
                .push(vec![Line::raw("middle"), Line::raw("stable")]);
            source
                .rows
                .push(vec![Line::raw("last"), Line::raw("endpoint")]);
        })
        .unwrap();
    refresh(&mut ui, window, 80);
    output::execute(&mut ui, "output.lines").unwrap();
    for _ in 0..3 {
        output::execute(&mut ui, "output.down").unwrap();
    }
    assert!(
        output::selected_text(&ui, window)
            .unwrap()
            .contains("middle\tstable")
    );
    let endpoints = ui.desktop.window(window).unwrap().output_selection.clone();
    ui.desktop
        .update_buffer(buffer, |content| {
            let source = table_mut(content);
            source.rows[1][1] = Line::raw("edited");
        })
        .unwrap();
    refresh(&mut ui, window, 80);
    assert!(!output::valid(&ui, window));
    assert_eq!(endpoints.anchor.line, 0);
    assert_eq!(endpoints.head.line, 3);
}
#[test]
fn unrelated_raw_owners_never_merge_into_a_false_markdown_row() {
    let mut input = table();
    let foreign: Arc<str> = "foreign source".into();
    input.rows[0][1].raw_source = Some(RawSource {
        text: foreign.clone(),
        range: 0..foreign.len(),
    });
    let (blocks, _) = projection(input, 80);
    assert!(blocks.source(1).unwrap().raw_source.is_none());
    assert_eq!(
        blocks.source(1).unwrap().to_string(),
        "👩‍💻中文\t  a\te\u{301}\n二行"
    );
}
#[test]
#[ignore = "显式记录大行映射耗时，不以机器速度作为功能门槛"]
fn mapped_large_card_reports_linear_source_walk() {
    for size in [4096, 8192, 16384, 32768] {
        let source = "a".repeat(size);
        let line = mapped_cell(&Line::raw(source), 9, 0);
        let started = std::time::Instant::now();
        let style = Style::default();
        let rows = selection::card_rows(&line, 60000, 60000, 0, &style);
        let ranges = rows
            .iter()
            .flat_map(|row| row.source_map.as_ref().unwrap().ranges.iter())
            .collect::<Vec<_>>();
        assert_eq!(ranges.len(), size);
        assert_eq!(ranges.first().unwrap().1, 0..1);
        assert_eq!(ranges.last().unwrap().1, size - 1..size);
        eprintln!(
            "mapped_card bytes={size} elapsed_us={}",
            started.elapsed().as_micros()
        );
    }
}
fn table_mut(content: &mut AppBuffer) -> &mut NativeTable {
    Arc::make_mut(content.blocks[0].table.as_mut().unwrap())
}
