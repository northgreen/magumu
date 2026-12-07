//! 围栏、源码保留和窄窗口网格布局不依赖外部模型
use super::*;
use crate::diagram::{Reply, Row};
use std::{collections::BTreeMap, sync::Arc};
use unicode_width::UnicodeWidthStr;

fn fixtures() -> Arc<BTreeMap<String, Reply>> {
    Arc::new(BTreeMap::from([(
        "flowchart LR\n A-->B\n".into(),
        Reply {
            generation: 1,
            backend: "fixture".into(),
            columns: 20,
            source_detail: false,
            rows: [
                "┌───────┐    ┌─────┐",
                "│ Start │───▶│ End │",
                "└───────┘    └─────┘",
            ]
            .into_iter()
            .map(|text| Row {
                text: text.into(),
                group: "diagram.text".into(),
            })
            .collect(),
            failure: None,
            diagnostic: String::new(),
        },
    )]))
}
#[test]
fn diagram_closed_fence_uses_prepared_grid_and_clips_without_wrapping() {
    let blocks = render_diagrams(
        "before\n\n```mermaid\nflowchart LR\n A-->B\n```\n\nafter",
        false,
        Some(fixtures()),
    );
    let grid = blocks.iter().find(|block| block.clip_grid).unwrap();
    assert_eq!(grid.lines.len(), 3);
    let narrow = crate::render::blocks::layout_block(grid, 7);
    assert_eq!(narrow.len(), 3, "窄窗口不可重排连线");
    assert!(narrow.iter().all(|line| {
        line.spans.iter().map(|s| s.content.width()).sum::<usize>() <= 7
    }));
    assert_eq!(narrow[1].spans[0].content, "│ Start");
    assert!(
        blocks
            .iter()
            .flat_map(|block| block.lines.iter())
            .any(|line| line
                .spans
                .iter()
                .any(|span| span.content.contains("after")))
    );
}
#[test]
fn diagram_unclosed_or_mismatched_fence_keeps_source_even_for_finished_history()
{
    for suffix in ["", "~~~\n", "``\n"] {
        let source = format!("```mermaid\nflowchart LR\n A-->B\n{suffix}");
        for live in [false, true] {
            let blocks = render_diagrams(&source, live, Some(fixtures()));
            assert!(blocks.iter().all(|block| !block.clip_grid));
            assert!(blocks.iter().flat_map(|block| block.lines.iter()).any(
                |line| {
                    line.spans.iter().any(|span| span.content.contains("A-->B"))
                }
            ));
        }
    }
}
#[test]
fn diagram_wide_grapheme_at_right_edge_is_not_split() {
    let block = NativeBlock {
        clip_grid: true,
        lines: vec![Line::raw("┌中文👩‍💻é┐")].into(),
        ..Default::default()
    };
    let clipped = crate::render::blocks::layout_block(&block, 6);
    let text = clipped[0]
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>();
    assert_eq!(text, "┌中文");
}
