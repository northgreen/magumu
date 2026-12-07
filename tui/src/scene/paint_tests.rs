//! 显式溢出布局与缩放旧帧均不能让双宽字跨越正文边界。
use super::*;
use crate::scene::{Batch, Edit, Geometry, Node, Overflow, Run, Size};
use std::collections::BTreeSet;

#[test]
fn clipped_cached_frame_keeps_neighbor_cells_and_whole_graphemes() {
    let mut source = Buffer::empty(Rect::new(0, 0, 8, 1));
    source[(2, 0)].set_symbol("界");
    source[(4, 0)].set_symbol("中");
    source[(6, 0)].set_symbol("Z");
    let mut target =
        Buffer::filled(Rect::new(0, 0, 8, 1), ratatui::buffer::Cell::new("│"));
    copy_cells(&source, &mut target, Rect::new(3, 0, 2, 1));
    assert_eq!(target[(2, 0)].symbol(), "│");
    assert_eq!(target[(3, 0)].symbol(), " ");
    assert_eq!(target[(4, 0)].symbol(), "│");
    assert_eq!(target[(5, 0)].symbol(), "│");
    assert_eq!(target[(6, 0)].symbol(), "│");
}

#[test]
fn oversized_text_geometry_cannot_paint_half_a_wordwrap_grapheme() {
    let mut tree = Tree::default();
    tree.apply(
        Batch {
            revision: 0,
            edits: vec![
                Edit::Put {
                    node: Node {
                        id: 1,
                        click: None,
                        highlight: None,
                        geometry: Geometry {
                            width: Size::Cells { value: 10 },
                            ..Default::default()
                        },
                        content: Content::Text {
                            runs: vec![Run {
                                text: "a界Z".into(),
                                highlight: None,
                                groups: vec![],
                            }],
                            overflow: Overflow::WordWrap,
                        },
                    },
                },
                Edit::Root { id: 1 },
            ],
        },
        &BTreeSet::new(),
    )
    .unwrap();
    let area = Rect::new(0, 0, 2, 3);
    let layout = super::super::layout::Engine::default()
        .layout(&tree, area, &BTreeMap::new())
        .unwrap();
    let mut cells = Buffer::empty(area);
    let theme = super::super::highlight::Theme::default()
        .compile(0)
        .unwrap();
    paint(&tree, &layout, &theme, &mut cells).unwrap();
    assert_eq!(cells[(0, 0)].symbol(), "a");
    assert_eq!(cells[(1, 0)].symbol(), " ");
    assert_eq!(tree.text(), "a界Z");
}
