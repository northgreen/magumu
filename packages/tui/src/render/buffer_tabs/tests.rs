//! Unicode字素、裁剪和尺寸变化的绘制/命中属性。
use super::*;
use proptest::prelude::*;
use ratatui::{
    buffer::Buffer,
    widgets::{Paragraph, Widget},
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn unicode_clipped_resized_tabs_share_visible_geometry(
        titles in prop::collection::vec(
            prop::collection::vec(
                prop::sample::select(vec!["中", "a", "👩‍💻", "e\u{301}"]),
                1..12,
            ).prop_map(|parts| parts.concat()), 1..10,
        ),
        widths in prop::collection::vec(1u16..120, 2..8),
        selected in any::<usize>(),
        scroll in any::<u16>(),
    ) {
        let mut desktop = Desktop::default();
        let ids = titles.iter().map(|title| {
            desktop.create_buffer(title, ())
        }).collect::<Vec<_>>();
        let tab = desktop.create_tab("test");
        let window = desktop.add_tiled(tab, ids[0], true).unwrap();
        desktop.set_buffer_tabs(window, Some(ids.clone())).unwrap();
        desktop.bind(window, ids[selected % ids.len()]).unwrap();
        desktop.viewport_mut(window).unwrap().scroll = scroll;
        for width in widths {
            let area = Rect::new(0, 0, width, 8);
            let view = desktop.window(window).unwrap();
            let row = row(view, area);
            let labels = layout(&desktop, view, area);
            let mut rendered = Buffer::empty(area);
            let mut end = row.x;
            for label in &labels {
                prop_assert_eq!(label.area.x, end);
                prop_assert_eq!(label.area.width as usize,
                    label.text.width());
                prop_assert!(label.area.right() <= row.right());
                prop_assert!(label.text.graphemes(true).all(|g| {
                    g != "👩" && g != "\u{200d}" && g != "💻"
                }), "裁剪应保留完整字素");
                Paragraph::new(label.text.clone()).render(
                    label.area, &mut rendered,
                );
                for x in label.area.x..label.area.right() {
                    let hit = labels.iter().find(|candidate| {
                        candidate.area.contains((x, row.y).into())
                    }).unwrap();
                    prop_assert_eq!(hit.index, label.index);
                }
                prop_assert!(rendered[(label.area.x, row.y)]
                    .symbol() == "●" || rendered[(label.area.x, row.y)]
                    .symbol() == "○");
                end = label.area.right();
            }
            for x in end..row.right() {
                prop_assert!(labels.iter().all(|label| {
                    !label.area.contains((x, row.y).into())
                }), "剩余空白列应保持无命中");
                prop_assert_eq!(rendered[(x, row.y)].symbol(), " ");
            }
        }
    }
}
