//! 验证相邻窗口的真实单元格边界；宽字必须整字折到下一屏幕行。
use magumu_tui::scene::{
    Batch, Content, Edit, Geometry, Node, Overflow, Run, Tree,
    highlight::Theme, layout::Engine, paint,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect};
use std::collections::{BTreeMap, BTreeSet};
use unicode_width::UnicodeWidthStr;

fn text_node(source: &str) -> Node {
    Node {
        id: 1,
        highlight: None,
        click: None,
        geometry: Geometry::default(),
        content: Content::Text {
            runs: vec![Run {
                text: source.into(),
                highlight: None,
                groups: vec![],
            }],
            overflow: Overflow::WordWrap,
        },
    }
}

fn tree(source: &str) -> Tree {
    let mut tree = Tree::default();
    tree.apply(
        Batch {
            revision: 0,
            edits: vec![
                Edit::Put {
                    node: text_node(source),
                },
                Edit::Root { id: 1 },
            ],
        },
        &BTreeSet::new(),
    )
    .unwrap();
    tree
}

fn assert_inside(cells: &Buffer, area: Rect) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let symbol = cells[(x, y)].symbol();
            assert!(
                usize::from(x) + symbol.width() <= usize::from(area.right()),
                "字素{symbol:?}在({x},{y})越过正文右边界{}",
                area.right(),
            );
        }
    }
}

#[test]
fn adjacent_windows_and_terminal_last_column_keep_whole_graphemes() {
    // 左窗口的宽字会侵入分隔线；右窗口同样输入会触发终端最后列自动折行。
    let source = "a界";
    let tree = tree(source);
    let theme = Theme::default().compile(0).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(5, 4)).unwrap();
    let areas = [Rect::new(0, 0, 2, 4), Rect::new(3, 0, 2, 4)];
    terminal
        .draw(|frame| {
            for area in areas {
                let layout = Engine::default()
                    .layout(&tree, area, &BTreeMap::new())
                    .unwrap();
                paint::paint(&tree, &layout, &theme, frame.buffer_mut())
                    .unwrap();
            }
            for y in 0..4 {
                frame.buffer_mut()[(2, y)].set_symbol("│");
            }
            for area in areas {
                assert_inside(frame.buffer_mut(), area);
            }
        })
        .unwrap();
    let cells = terminal.backend().buffer();
    for area in areas {
        assert_eq!(cells[(area.x, 0)].symbol(), "a");
        assert_eq!(cells[(area.x, 1)].symbol(), "界");
    }
    for y in 0..4 {
        assert_eq!(cells[(2, y)].symbol(), "│");
    }
}
