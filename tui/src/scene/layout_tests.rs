//! 对照新布局与缓存重用，检查嵌套滚动、剪裁和实际单元格
use super::*;
use highlight::Theme;
use layout::{Engine, Offset};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
fn node(id: u64, content: Content) -> Node {
    Node {
        id,
        click: None,
        highlight: None,
        geometry: Geometry::default(),
        content,
    }
}
fn text(id: u64, value: &str) -> Node {
    node(
        id,
        Content::Text {
            runs: vec![Run {
                groups: vec![],
                text: value.into(),
                highlight: None,
            }],
            overflow: Overflow::Wrap,
        },
    )
}
fn tree(nodes: Vec<Node>, root: u64) -> Tree {
    let mut tree = Tree::default();
    let mut edits = nodes
        .into_iter()
        .map(|node| Edit::Put { node })
        .collect::<Vec<_>>();
    edits.push(Edit::Root { id: root });
    tree.apply(
        Batch { revision: 0, edits },
        &BTreeSet::from(["sample.text".into()]),
    )
    .unwrap();
    tree
}
fn line(buffer: &Buffer, y: u16) -> String {
    (buffer.area.x..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}
#[test]
fn text_constraint_reuse_matches_fresh_layout_inside_nested_scrolls() {
    for height in [
        Size::Auto,
        Size::Cells { value: 2 },
        Size::Flex { weight: 1 },
    ] {
        let mut leaf = text(1, "one two 中文\nthree four\nfive six");
        leaf.geometry.height = height;
        let tree = tree(
            vec![
                leaf,
                node(2, Content::Scroll { child: 1 }),
                node(
                    3,
                    Content::Box {
                        child: 2,
                        padding: 1,
                        border: true,
                    },
                ),
                node(4, Content::Scroll { child: 3 }),
            ],
            4,
        );
        let mut cached = Engine::default();
        for (width, height) in [(12, 8), (12, 9), (11, 8), (12, 8)] {
            let area = Rect::new(0, 0, width, height);
            let offsets = BTreeMap::from([(4, Offset { x: 0, y: 1 })]);
            let actual = cached.layout(&tree, area, &offsets).unwrap();
            let fresh =
                Engine::default().layout(&tree, area, &offsets).unwrap();
            assert_eq!(actual.scroll_bounds, fresh.scroll_bounds);
            assert_eq!(
                actual
                    .placements
                    .iter()
                    .map(|p| (p.node, p.region, p.clip))
                    .collect::<Vec<_>>(),
                fresh
                    .placements
                    .iter()
                    .map(|p| (p.node, p.region, p.clip))
                    .collect::<Vec<_>>()
            );
            let mut actual_cells = Buffer::empty(area);
            let mut fresh_cells = Buffer::empty(area);
            let theme = Theme::default().compile(0).unwrap();
            paint::paint(&tree, &actual, &theme, &mut actual_cells).unwrap();
            paint::paint(&tree, &fresh, &theme, &mut fresh_cells).unwrap();
            assert_eq!(actual_cells, fresh_cells);
            for y in 0..height {
                for x in 0..width {
                    assert_eq!(actual.hit(x, y), fresh.hit(x, y));
                }
            }
        }
    }
}
#[test]
fn row_distributes_flex_cells_and_theme_change_reuses_geometry_and_text() {
    let mut left = text(1, "LEFT");
    left.geometry.width = Size::Flex { weight: 1 };
    left.highlight = Some("sample.text".into());
    let mut right = text(2, "RIGHT");
    right.geometry.width = Size::Flex { weight: 2 };
    let tree = tree(
        vec![
            left,
            right,
            node(
                3,
                Content::Row {
                    children: vec![1, 2],
                    gap: 1,
                },
            ),
        ],
        3,
    );
    let mut engine = Engine::default();
    let area = Rect::new(0, 0, 20, 4);
    let layout = engine.layout(&tree, area, &BTreeMap::new()).unwrap();
    assert_eq!(layout.placements[1].region.width, 6);
    assert_eq!(layout.placements[2].region.x, 7);
    assert_eq!(layout.placements[2].region.width, 13);
    let mut buffer = Buffer::empty(area);
    let theme = |foreground: &str, revision| {
        serde_json::from_value::<Theme>(
            json!({"groups":{"sample.text":{"kind":"style","foreground":foreground}}}),
        )
        .unwrap()
        .compile(revision)
        .unwrap()
    };
    paint::paint(&tree, &layout, &theme("red", 1), &mut buffer).unwrap();
    assert_eq!(buffer[(0, 0)].fg, Color::Red);
    paint::paint(&tree, &layout, &theme("green", 2), &mut buffer).unwrap();
    assert_eq!(buffer[(0, 0)].fg, Color::Green);
    assert!(line(&buffer, 0).starts_with("LEFT   RIGHT"));
    let next = engine.layout(&tree, area, &BTreeMap::new()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&layout.text[&1], &next.text[&1]));
    assert_eq!(tree.revision(), 1);
}
#[test]
fn scroll_clips_to_viewport_and_clamps_extreme_offsets_without_changing_shared_tree()
 {
    let tree = tree(
        vec![
            text(1, "one\ntwo\nthree\nfour"),
            text(2, "five\nsix"),
            node(
                3,
                Content::Column {
                    children: vec![1, 2],
                    gap: 0,
                },
            ),
            node(4, Content::Scroll { child: 3 }),
        ],
        4,
    );
    let area = Rect::new(0, 0, 8, 3);
    let mut engine = Engine::default();
    let mut other = Engine::default();
    let initial = engine.layout(&tree, area, &BTreeMap::new()).unwrap();
    assert_eq!(initial.scroll_bounds[&4].height, 3);
    let scrolled = engine
        .layout(
            &tree,
            area,
            &BTreeMap::from([(
                4,
                Offset {
                    x: u32::MAX,
                    y: u32::MAX,
                },
            )]),
        )
        .unwrap();
    let mut buffer = Buffer::empty(area);
    paint::paint(
        &tree,
        &scrolled,
        &Theme::default().compile(0).unwrap(),
        &mut buffer,
    )
    .unwrap();
    assert_eq!(line(&buffer, 0).trim(), "four");
    assert_eq!(line(&buffer, 1).trim(), "five");
    assert_eq!(line(&buffer, 2).trim(), "six");
    assert_eq!(scrolled.hit(0, 1), Some(2));
    let unchanged = other.layout(&tree, area, &BTreeMap::new()).unwrap();
    paint::paint(
        &tree,
        &unchanged,
        &Theme::default().compile(1).unwrap(),
        &mut buffer,
    )
    .unwrap();
    assert_eq!(line(&buffer, 0).trim(), "one");
}
#[test]
fn unicode_box_background_and_width_specific_layout_do_not_split_cross_run_graphemes()
 {
    let leaf = node(
        1,
        Content::Text {
            runs: vec![
                Run {
                    groups: vec![],
                    text: "👩".into(),
                    highlight: None,
                },
                Run {
                    groups: vec![],
                    text: "\u{200d}💻中文".into(),
                    highlight: None,
                },
            ],
            overflow: Overflow::Wrap,
        },
    );
    let mut outer = node(
        2,
        Content::Box {
            child: 1,
            padding: 1,
            border: true,
        },
    );
    outer.highlight = Some("sample.text".into());
    let tree = tree(vec![leaf, outer], 2);
    let mut engine = Engine::default();
    let area = Rect::new(0, 0, 6, 8);
    let layout = engine.layout(&tree, area, &BTreeMap::new()).unwrap();
    let rows = &layout.text[&1];
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].fragments[0].text, "👩‍💻");
    let theme: Theme = serde_json::from_value(
        json!({"groups":{"sample.text":{"kind":"style","background":"blue"}}}),
    )
    .unwrap();
    let mut buffer = Buffer::empty(area);
    paint::paint(&tree, &layout, &theme.compile(1).unwrap(), &mut buffer)
        .unwrap();
    assert_eq!(buffer[(2, 2)].bg, Color::Blue);
    assert_eq!(buffer[(3, 2)].bg, Color::Blue);
    assert_eq!(buffer[(0, 0)].symbol(), "┌");
    let wider = Engine::default()
        .layout(&tree, Rect::new(0, 0, 10, 8), &BTreeMap::new())
        .unwrap();
    assert_eq!(wider.text[&1].len(), 1);
    assert_eq!(layout.text[&1].len(), 3);
}
#[test]
fn clipping_and_ellipsis_preserve_source_and_stale_layout_is_rejected() {
    let mut first = text(1, "abcdef");
    if let Content::Text { overflow, .. } = &mut first.content {
        *overflow = Overflow::Ellipsis;
    }
    let mut tree = tree(vec![first], 1);
    let area = Rect::new(0, 0, 3, 1);
    let layout = Engine::default()
        .layout(&tree, area, &BTreeMap::new())
        .unwrap();
    let mut buffer = Buffer::empty(area);
    paint::paint(
        &tree,
        &layout,
        &Theme::default().compile(0).unwrap(),
        &mut buffer,
    )
    .unwrap();
    assert_eq!(line(&buffer, 0), "ab…");
    tree.apply(
        Batch {
            revision: 1,
            edits: vec![Edit::Put {
                node: text(1, "updated"),
            }],
        },
        &BTreeSet::new(),
    )
    .unwrap();
    assert!(
        paint::paint(
            &tree,
            &layout,
            &Theme::default().compile(0).unwrap(),
            &mut buffer
        )
        .is_err()
    );
}

#[test]
fn unrelated_trees_with_equal_ids_and_revisions_cannot_share_layout_or_paint() {
    let first = tree(vec![text(1, "FIRST")], 1);
    let second = tree(vec![text(1, "SECOND")], 1);
    let mut engine = Engine::default();
    let area = Rect::new(0, 0, 8, 2);
    let old = engine.layout(&first, area, &BTreeMap::new()).unwrap();
    let next = engine.layout(&second, area, &BTreeMap::new()).unwrap();
    let theme = Theme::default().compile(0).unwrap();
    let mut buffer = Buffer::empty(area);
    assert!(paint::paint(&second, &old, &theme, &mut buffer).is_err());
    paint::paint(&second, &next, &theme, &mut buffer).unwrap();
    assert!(line(&buffer, 0).starts_with("SECOND"));
}
#[test]
fn replacing_wide_text_without_background_forces_the_old_continuation_blank() {
    use ratatui::{buffer::Buffer, layout::Rect, style::Style};
    let mut previous = Buffer::empty(Rect::new(0, 0, 40, 1));
    previous.set_string(0, 0, "组件 lua-model 已退役", Style::default());
    let mut next = Buffer::empty(previous.area);
    next.set_string(0, 0, "组件 lua-runtime 已退役", Style::default());
    super::paint::preserve_wide_transitions(&previous, &mut next);
    assert!(
        previous
            .diff(&next)
            .iter()
            .any(|(x, y, cell)| *x == 16 && *y == 0 && cell.symbol() == " ")
    );
    // 内容缓存和心跳可以再次提交相同帧，清尾标记不能变成永久写指令。
    assert!(next.diff(&next.clone()).is_empty());
}
