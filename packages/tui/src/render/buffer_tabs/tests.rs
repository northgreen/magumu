//! Unicode字素、裁剪和尺寸变化的绘制/命中属性。
use super::*;
use proptest::prelude::*;
use ratatui::{buffer::Buffer, widgets::Widget};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn shared_buffer_windows_choose_independent_tab_geometry(
        width in 0u16..120,
        height in 0u16..40,
        border in any::<bool>(),
        title in any::<bool>(),
        configured in any::<bool>(),
    ) {
        let mut desktop = Desktop::default();
        let buffer = desktop.create_buffer("共享内容", ());
        let tab = desktop.create_tab("窗口选项");
        let hidden = desktop.add_tiled(tab, buffer, true).unwrap();
        let shown = desktop.add_tiled(tab, buffer, true).unwrap();
        let tabs = configured.then_some(vec![buffer]);
        let area = Rect::new(3, 5, width, height);
        for (id, tab_bar) in [(hidden, false), (shown, true)] {
            desktop.set_buffer_tabs(id, tabs.clone()).unwrap();
            let options = crate::framework::WindowOptions {
                border, title, tab_bar, ..Default::default()
            };
            desktop.set_window_options(id, options).unwrap();
            let window = desktop.window(id).unwrap();
            let plain = options.content_rect(area);
            let reserved = u16::from(tab_bar && configured).min(plain.height);
            prop_assert_eq!(visible(window), tab_bar && configured);
            prop_assert_eq!(window.content_rect(area), Rect::new(
                plain.x, plain.y + reserved, plain.width,
                plain.height - reserved,
            ));
            prop_assert_eq!(row(window, area).height, reserved);
            if !tab_bar || !configured {
                prop_assert!(row(window, area).is_empty());
                prop_assert!(layout(&desktop, window, area).is_empty());
            }
            prop_assert_eq!(window.buffer, buffer);
            prop_assert_eq!(&window.buffer_tabs, &tabs);
        }
    }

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
        let theme = crate::render::theme(&crate::Ui::new(Default::default()));
        for width in widths {
            let area = Rect::new(0, 0, width, 8);
            let view = desktop.window(window).unwrap();
            let row = row(view, area);
            let labels = layout(&desktop, view, area);
            let mut rendered = Buffer::empty(area);
            let mut end = row.x;
            for label in labels.iter().cloned() {
                prop_assert_eq!(label.area.x, end);
                prop_assert_eq!(label.area.width as usize,
                    label.text.width());
                prop_assert!(label.area.right() <= row.right());
                prop_assert!(label.text.graphemes(true).all(|g| {
                    g != "👩" && g != "\u{200d}" && g != "💻"
                }), "裁剪应保留完整字素");
                let (index, area, active) = (label.index, label.area, label.active);
                label.line(&theme).render(area, &mut rendered);
                for x in area.x..area.right() {
                    let hit = labels.iter().find(|candidate| {
                        candidate.area.contains((x, row.y).into())
                    }).unwrap();
                    prop_assert_eq!(hit.index, index);
                }
                let marker = &rendered[(area.x, row.y)];
                prop_assert_eq!(marker.symbol(), if active { "│" } else { " " });
                if active {
                    prop_assert_eq!(Some(marker.fg), theme.style("buffer_tab.active").bg);
                }
                if area.width > 1 {
                    let group = if active { "buffer_tab.active" } else { "buffer_tab.inactive" };
                    prop_assert_eq!(Some(rendered[(area.x + 1, row.y)].bg), theme.style(group).bg);
                }
                end = area.right();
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
