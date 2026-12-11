use magumu_tui::framework::*;
use ratatui::layout::Rect;

fn setup() -> (Desktop<String>, BufferId, TabId, WindowId) {
    let mut desktop = Desktop::default();
    let buffer = desktop.create_buffer("document", "共享原文".into());
    let tab = desktop.create_tab("one");
    let window = desktop.add_tiled(tab, buffer, true).unwrap();
    (desktop, buffer, tab, window)
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn terminal_window_tabs_release_all_references_without_closing_other_content(
        title in "[a-z中]{1,16}", scroll in 0u16..1000,
    ) {
        let (mut desktop, first, tab, first_window) = setup();
        let terminal = desktop.create_buffer(title, String::new());
        desktop.set_buffer_tabs(first_window, Some(vec![first, terminal]))
            .unwrap();
        desktop.viewport_mut(first_window).unwrap().scroll = scroll;
        let second = desktop.add_tiled(tab, terminal, true).unwrap();
        desktop.set_buffer_tabs(second, Some(vec![terminal, first])).unwrap();
        assert!(desktop.has_buffer_view(terminal));

        desktop.release_buffer_views(terminal).unwrap();
        assert!(!desktop.has_buffer_view(terminal));
        assert_eq!(desktop.window(first_window).unwrap().viewport.scroll, scroll);
        assert_eq!(desktop.window(second).unwrap().buffer, first);
        assert!(desktop.take_closed_buffer_views().contains(&terminal));
        assert!(desktop.buffer(terminal).is_none());
        assert!(desktop.take_closed_buffer_views().is_empty());
    }

    #[test]
    fn terminal_window_tabs_close_records_hidden_references(
        title in "[a-z中]{1,16}", close_tab in proptest::bool::ANY,
    ) {
        let (mut desktop, first, tab, window) = setup();
        let terminal = desktop.create_buffer(title, String::new());
        desktop.set_buffer_tabs(window, Some(vec![first, terminal])).unwrap();
        if close_tab {
            desktop.close_tab(tab).unwrap();
            assert!(desktop.take_closed_buffer_views().is_empty());
            assert!(desktop.has_buffer_view(terminal));
            assert!(desktop.window(window).is_some());
            assert_eq!(desktop.membership_count(window), 0);
            let tab = desktop.create_tab("reattach");
            desktop.attach_tab_window(tab, window).unwrap();
            assert_eq!(desktop.window(window).unwrap().buffer, first);
            assert_eq!(desktop.membership_count(window), 1);
            desktop.close_window(window).unwrap();
        } else {
            desktop.close_window(window).unwrap();
        }
        assert!(desktop.take_closed_buffer_views().contains(&terminal));
        assert!(!desktop.has_buffer_view(terminal));
        assert!(desktop.buffer(terminal).is_none());
    }

    #[test]
    fn terminal_window_tabs_remove_hidden_reference_notifies_owner(
        title in "[a-z中]{1,16}",
    ) {
        let (mut desktop, first, _, window) = setup();
        let terminal = desktop.create_buffer(title, String::new());
        desktop.set_buffer_tabs(window, Some(vec![first, terminal])).unwrap();
        desktop.set_buffer_tabs(window, Some(vec![first])).unwrap();
        assert!(desktop.take_closed_buffer_views().contains(&terminal));
        assert!(!desktop.has_buffer_view(terminal));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(16))]
    #[test]
    fn g4_window_buffer_tabs_keep_real_references_and_window_positions(
        scroll in 0u16..1000,
        cursor in 0usize..1000,
        title in "[a-z]{1,12}",
    ) {
        let (mut desktop, first, _, window) = setup();
        let second = desktop.create_buffer(title, String::new());
        desktop.set_buffer_tabs(window, Some(vec![first, second])).unwrap();
        desktop.viewport_mut(window).unwrap().scroll = scroll;
        desktop.viewport_mut(window).unwrap().cursor = cursor;
        desktop.output_selection_mut(window).unwrap().mode = OutputMode::Visual;
        desktop.bind(window, second).unwrap();
        assert_eq!(desktop.window(window).unwrap().viewport.scroll, 0);
        assert_eq!(desktop.remove_buffer(first), Err(FrameworkError::BufferInUse));
        desktop.bind(window, first).unwrap();
        let view = desktop.window(window).unwrap();
        assert_eq!(view.viewport.scroll, scroll);
        assert_eq!(view.viewport.cursor, cursor);
        assert_eq!(view.output_selection.mode, OutputMode::Visual);
        desktop.close_window(window).unwrap();
        assert!(desktop.buffer(first).is_none());
        assert!(desktop.buffer(second).is_none());
        assert_eq!(desktop.take_closed_buffer_views(),
            std::collections::BTreeSet::from([first, second]));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn g4_window_followup_binding_preserves_range_and_releases_drag(
        line in 0usize..1000,
        byte in 0usize..1000,
        extent in 1usize..1000,
        linewise in proptest::bool::ANY,
        scroll in 0u16..1000,
    ) {
        let (mut desktop, first, _, window) = setup();
        let second = desktop.create_buffer("other", String::new());
        let mut selected = OutputSelection {
            mode: if linewise {
                OutputMode::VisualLine
            } else {
                OutputMode::Visual
            },
            anchor: SourcePoint { line, byte },
            head: SourcePoint { line, byte: byte + extent },
            buffer: Some(first),
            dragging: true,
            ..Default::default()
        };
        *desktop.output_selection_mut(window).unwrap() = selected.clone();
        desktop.viewport_mut(window).unwrap().scroll = scroll;

        desktop.bind(window, second).unwrap();
        assert!(!desktop.window(window).unwrap().output_selection.dragging);
        // 释放事件发生在另一个内容展示期间，原窗口只保存稳定源范围。
        desktop.output_selection_mut(window).unwrap().dragging = false;
        desktop.bind(window, first).unwrap();

        selected.dragging = false;
        let restored = desktop.window(window).unwrap();
        assert_eq!(restored.output_selection, selected);
        assert_eq!(restored.viewport.scroll, scroll);
        desktop.bind(window, second).unwrap();
        desktop.bind(window, first).unwrap();
        assert_eq!(desktop.window(window).unwrap().output_selection, selected);
    }

    #[test]
    fn g4_window_followup_tabs_deduplicate_stably_and_cycle_every_reference(
        prefix in proptest::collection::vec(0usize..3, 0..32),
    ) {
        let (mut desktop, first, _, window) = setup();
        let second = desktop.create_buffer("second", String::new());
        let third = desktop.create_buffer("third", String::new());
        let buffers = [first, second, third];
        let mut declared = prefix
            .into_iter()
            .map(|index| buffers[index])
            .collect::<Vec<_>>();
        declared.extend([first, second, first, third]);
        let mut expected = Vec::new();
        for buffer in &declared {
            if !expected.contains(buffer) {
                expected.push(*buffer);
            }
        }

        desktop.set_buffer_tabs(window, Some(declared)).unwrap();
        assert_eq!(
            desktop.window(window).unwrap().buffer_tabs,
            Some(expected.clone()),
        );
        let initial = expected.iter().position(|id| *id == first).unwrap();
        for step in 1..=expected.len() {
            let next = desktop.adjacent_buffer(window, 1).unwrap();
            assert_eq!(next, expected[(initial + step) % expected.len()]);
            desktop.bind(window, next).unwrap();
        }
        assert_eq!(desktop.window(window).unwrap().buffer, first);
        for step in 1..=expected.len() {
            let previous = desktop.adjacent_buffer(window, -1).unwrap();
            let index = (initial + expected.len() - step) % expected.len();
            assert_eq!(previous, expected[index]);
            desktop.bind(window, previous).unwrap();
        }
        assert_eq!(desktop.window(window).unwrap().buffer, first);
    }
}

#[test]
fn visual_options_are_view_local_and_do_not_create_modal_authority() {
    let (mut desktop, buffer, tab, first) = setup();
    let options = WindowOptions {
        border: false,
        title: false,
        separator: true,
        tab_bar: false,
        backdrop: Backdrop::Dim,
    };
    desktop.set_window_options(first, options).unwrap();
    let second = desktop
        .split(first, Axis::Horizontal, SplitSize::Percent(50))
        .unwrap();
    assert_eq!(desktop.window(second).unwrap().options, options);
    desktop
        .set_window_options(second, WindowOptions::default())
        .unwrap();
    assert_eq!(desktop.window(first).unwrap().options, options);
    let overlay = desktop
        .open_float(tab, buffer, FloatPlacement::default(), false)
        .unwrap();
    desktop.set_window_options(overlay, options).unwrap();
    assert_eq!(desktop.modal(), None, "遮罩和模态是不同的策略");
    assert_ne!(desktop.focused(), Some(overlay));
    desktop.close_window(overlay).unwrap();
    assert_eq!(desktop.window(first).unwrap().options, options);
}
#[test]
fn docking_restores_original_slot_when_remaining_layout_is_unchanged() {
    let (mut desktop, _, tab, window) = setup();
    desktop
        .decorate_window(window, Some("自定义窗口".into()), false)
        .unwrap();
    let second = desktop
        .split(window, Axis::Vertical, SplitSize::Percent(30))
        .unwrap();
    let layout = desktop.tab(tab).unwrap().layout.clone();
    assert_eq!(
        desktop.window(second).unwrap().title.as_deref(),
        Some("自定义窗口")
    );
    assert!(!desktop.window(second).unwrap().options.border);
    desktop
        .set_float(second, FloatPlacement::default())
        .unwrap();
    desktop.dock(second).unwrap();
    assert_eq!(desktop.tab(tab).unwrap().layout, layout);
}
#[test]
fn nonfocusable_overlays_receive_pointer_hits_without_stealing_keyboard_focus()
{
    let (mut d, b, t, w) = setup();
    let overlay = d
        .open_float(t, b, FloatPlacement::default(), false)
        .unwrap();
    assert_eq!(d.focused(), Some(w));
    assert_eq!(d.hit_test(Rect::new(0, 0, 100, 30), 50, 15), Some(overlay));
    assert_eq!(d.focus(overlay), Err(FrameworkError::NotFocusable));
}
#[test]
fn shared_buffers_have_independent_window_state_and_lifetime() {
    let (mut d, b, t, w) = setup();
    let second = d
        .split(w, Axis::Horizontal, SplitSize::Percent(50))
        .unwrap();
    d.viewport_mut(w).unwrap().scroll = 10;
    d.viewport_mut(w).unwrap().cursor = 4;
    d.viewport_mut(second).unwrap().scroll = 20;
    d.update_buffer(b, |text| text.push_str("，已更新"))
        .unwrap();
    assert_eq!(d.window(second).unwrap().buffer, b);
    assert_eq!(d.buffer(b).unwrap().revision, 1);
    assert_eq!(d.take_invalidated(), vec![w, second]);
    assert_eq!(d.window(w).unwrap().viewport.scroll, 10);
    assert_eq!(d.window(second).unwrap().viewport.scroll, 20);
    assert_eq!(d.remove_buffer(b), Err(FrameworkError::BufferInUse));
    d.close_window(second).unwrap();
    assert!(d.buffer(b).unwrap().content.contains("已更新"));
    assert_eq!(
        d.tab(t).unwrap().layout.as_ref().unwrap().windows(),
        vec![w]
    );
    d.close_window(w).unwrap();
    assert!(d.buffer(b).is_none());
    assert_eq!(
        d.take_closed_buffer_views(),
        std::collections::BTreeSet::from([b])
    );
}
#[test]
fn nested_tiles_cover_area_without_overlap_on_resize() {
    let (mut d, _, _, w) = setup();
    let right = d
        .split(w, Axis::Horizontal, SplitSize::Percent(35))
        .unwrap();
    d.split(right, Axis::Vertical, SplitSize::Second(7))
        .unwrap();
    for width in [0, 1, 8, 48, 120] {
        for height in [0, 1, 6, 24, 50] {
            let bounds = Rect::new(2, 3, width, height);
            let placements = d.arrange(bounds);
            let mut cells = std::collections::BTreeSet::new();
            for p in placements {
                assert!(
                    p.area.x >= bounds.x
                        && p.area.y >= bounds.y
                        && p.area.right() <= bounds.right()
                        && p.area.bottom() <= bounds.bottom()
                );
                for y in p.area.y..p.area.bottom() {
                    for x in p.area.x..p.area.right() {
                        assert!(cells.insert((x, y)));
                    }
                }
            }
            assert_eq!(cells.len(), usize::from(width) * usize::from(height));
        }
    }
}
#[test]
fn floating_layer_hit_testing_and_focus_restore_follow_z_order() {
    let (mut d, b, t, w) = setup();
    let lower = d.open_float(t, b, FloatPlacement::default(), true).unwrap();
    let upper = d.open_float(t, b, FloatPlacement::default(), true).unwrap();
    let area = Rect::new(0, 0, 100, 30);
    assert_eq!(d.hit_test(area, 50, 15), Some(upper));
    d.focus(lower).unwrap();
    assert_eq!(d.hit_test(area, 50, 15), Some(lower));
    d.close_window(lower).unwrap();
    assert!(d.focused().is_some());
    d.close_window(upper).unwrap();
    assert_eq!(d.focused(), Some(w));
}
#[test]
fn modal_windows_block_background_focus_and_tab_switches() {
    let (mut d, b, t, w) = setup();
    let second = d.create_tab("two");
    let modal = d
        .open_float(
            t,
            b,
            FloatPlacement {
                modal: true,
                ..Default::default()
            },
            true,
        )
        .unwrap();
    assert_eq!(d.focus(w), Err(FrameworkError::ModalBlocked));
    assert_eq!(d.select_tab(second), Err(FrameworkError::ModalBlocked));
    assert_eq!(d.hit_test(Rect::new(0, 0, 100, 30), 0, 0), None);
    d.cycle_focus(1).unwrap();
    assert_eq!(d.focused(), Some(modal));
    d.close_window(modal).unwrap();
    assert_eq!(d.focused(), Some(w));
    d.select_tab(second).unwrap();
}
#[test]
fn same_window_can_float_and_dock_without_changing_buffer_or_cursor() {
    let (mut d, b, _, w) = setup();
    d.viewport_mut(w).unwrap().cursor = 9;
    d.set_float(w, FloatPlacement::default()).unwrap();
    assert!(d.arrange(Rect::new(0, 0, 80, 24))[0].floating);
    d.dock(w).unwrap();
    assert_eq!(d.window(w).unwrap().buffer, b);
    assert_eq!(d.window(w).unwrap().viewport.cursor, 9);
    assert!(!d.arrange(Rect::new(0, 0, 80, 24))[0].floating);
}
#[test]
fn anchored_floats_reposition_and_close_with_their_parent() {
    let (mut d, b, t, w) = setup();
    let float = d
        .open_float(
            t,
            b,
            FloatPlacement {
                anchor: Anchor::Window(w),
                align: Align::AboveLeft,
                width: Dimension::Cells(20),
                height: Dimension::Cells(5),
                offset_x: -20,
                offset_y: -10,
                ..Default::default()
            },
            false,
        )
        .unwrap();
    for bounds in [Rect::new(0, 0, 80, 24), Rect::new(0, 0, 10, 3)] {
        let p = d
            .arrange(bounds)
            .into_iter()
            .find(|p| p.window == float)
            .unwrap();
        assert!(
            p.area.right() <= bounds.right()
                && p.area.bottom() <= bounds.bottom()
        );
    }
    assert_eq!(
        d.set_float(
            w,
            FloatPlacement {
                anchor: Anchor::Window(float),
                ..Default::default()
            }
        ),
        Err(FrameworkError::InvalidAnchor)
    );
    d.close_window(w).unwrap();
    assert!(d.window(float).is_none());
    assert!(d.buffer(b).is_none());
}
#[test]
fn layout_validation_and_stale_handles_do_not_mutate_valid_state() {
    let (mut d, b, t, w) = setup();
    let second = d.split(w, Axis::Vertical, SplitSize::Percent(50)).unwrap();
    assert_eq!(
        d.set_layout(
            t,
            Tile::split(
                Axis::Horizontal,
                SplitSize::Percent(50),
                Tile::Window(w),
                Tile::Window(w)
            )
        ),
        Err(FrameworkError::InvalidLayout)
    );
    assert_eq!(
        d.tab(t).unwrap().layout.as_ref().unwrap().windows(),
        vec![w, second]
    );
    assert_eq!(
        d.bind(w, BufferId(9999)),
        Err(FrameworkError::UnknownBuffer)
    );
    assert_eq!(d.window(w).unwrap().buffer, b);
    d.close_window(second).unwrap();
    assert_eq!(d.focus(second), Err(FrameworkError::UnknownWindow));
}
#[test]
fn tabs_keep_independent_focus_and_share_buffers_without_ownership() {
    let (mut d, b, one, w) = setup();
    let two = d.create_tab("two");
    let other = d.add_tiled(two, b, true).unwrap();
    d.select_tab(two).unwrap();
    assert_eq!(d.focused(), Some(other));
    d.select_tab(one).unwrap();
    assert_eq!(d.focused(), Some(w));
    d.close_tab(two).unwrap();
    assert!(d.buffer(b).is_some());
}
