use magumu_tui::framework::*;
use proptest::prelude::*;
use ratatui::layout::Rect;
use std::collections::BTreeSet;

fn setup() -> (Desktop<String>, TabId, WindowId, BufferId) {
    let mut desktop = Desktop::default();
    let buffer = desktop.create_buffer("content", String::new());
    let tab = desktop.create_tab("initial");
    let window = desktop.add_tiled(tab, buffer, true).unwrap();
    (desktop, tab, window, buffer)
}

fn assert_invariants(desktop: &Desktop<String>, seed: u64) {
    let mut referenced = BTreeSet::new();
    for window in desktop.windows() {
        referenced.insert(window.buffer);
        if let Some(buffers) = &window.buffer_tabs {
            assert!(!buffers.is_empty(), "seed={seed}");
            assert!(buffers.contains(&window.buffer), "seed={seed}");
            let unique = buffers.iter().copied().collect::<BTreeSet<_>>();
            assert_eq!(unique.len(), buffers.len(), "seed={seed}");
            referenced.extend(buffers.iter().copied());
        }
    }
    assert_eq!(
        referenced,
        desktop.buffers().map(|b| b.id).collect(),
        "seed={seed}"
    );
    for tab in desktop.tabs() {
        let tiled = tab
            .members
            .iter()
            .filter_map(|(id, member)| {
                matches!(member.mode, WindowMode::Tiled).then_some(*id)
            })
            .collect::<BTreeSet<_>>();
        let leaves = tab.layout.as_ref().map(Tile::windows).unwrap_or_default();
        assert_eq!(tiled, leaves.iter().copied().collect(), "seed={seed}");
        assert_eq!(tiled.len(), leaves.len(), "seed={seed}");
        for id in tab.members.keys() {
            assert!(desktop.window(*id).is_some(), "seed={seed}");
        }
        if let Some(focus) = tab.focus {
            assert!(tab.members.contains_key(&focus), "seed={seed}");
            assert!(desktop.window(focus).unwrap().focusable, "seed={seed}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn bounded_layout_sequences_preserve_global_references(seed in any::<u64>()) {
        let (mut desktop, _, _, _) = setup();
        let mut random = seed;
        for step in 0..32 {
            random = random.wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let tabs = desktop.tabs().map(|t| t.id).collect::<Vec<_>>();
            if tabs.is_empty() {
                desktop.create_tab("empty");
            }
            let tab = desktop.active_tab().unwrap();
            let windows = desktop.windows().map(|w| w.id).collect::<Vec<_>>();
            let selected = windows.get((random >> 8) as usize
                % windows.len().max(1)).copied();
            match (random % 11, selected) {
                (0, _) if desktop.tabs().count() < 3 => {
                    let layout = desktop.tab(tab).unwrap().clone();
                    let next = desktop.inherit_tab(format!("tab {step}")).unwrap();
                    assert_eq!(desktop.tab(next).unwrap().layout, layout.layout);
                    assert_eq!(desktop.tab(next).unwrap().members, layout.members);
                    desktop.select_tab(next).unwrap();
                }
                (1, Some(id)) => {
                    let _ = desktop.attach_tab_window(tab, id);
                }
                (2, Some(id)) if windows.len() < 8 => {
                    let _ = desktop.split(id, Axis::Horizontal,
                        SplitSize::Percent((random % 100) as u16));
                }
                (3, Some(id)) => {
                    let buffer = desktop.create_buffer(format!("{seed}/{step}"),
                        String::new());
                    desktop.bind(id, buffer).unwrap();
                }
                (4, Some(id)) => {
                    let _ = desktop.detach_tab_window(tab, id);
                }
                (5, Some(id)) => { desktop.close_window(id).unwrap(); }
                (6, _) if desktop.tabs().count() > 1 => {
                    desktop.close_tab(tab).unwrap();
                }
                (7, Some(id)) => {
                    let _ = desktop.set_float(id, FloatPlacement::default());
                }
                (8, Some(id)) => { let _ = desktop.dock(id); }
                (9, _) => { desktop.cycle_tab(1).unwrap(); }
                (_, None) => {
                    let buffer = desktop.create_buffer("new", String::new());
                    desktop.add_tiled(tab, buffer, true).unwrap();
                }
                _ => {}
            }
            let views = desktop.windows().cloned().collect::<Vec<_>>();
            let bounds = Rect::new(0, 0, (random % 120) as u16,
                ((random >> 16) % 40) as u16);
            for place in desktop.arrange(bounds) {
                assert!(place.area.right() <= bounds.right(), "seed={seed}");
                assert!(place.area.bottom() <= bounds.bottom(), "seed={seed}");
            }
            assert_eq!(views, desktop.windows().cloned().collect::<Vec<_>>(),
                "arrange mutated source views; seed={seed}");
            assert_invariants(&desktop, seed);
        }
    }

    #[test]
    fn detach_and_tab_close_keep_global_identity_until_buffer_release(
        scroll in 0u16..1000, cursor in 0usize..1000,
    ) {
        let (mut desktop, first, window, buffer) = setup();
        desktop.viewport_mut(window).unwrap().scroll = scroll;
        desktop.viewport_mut(window).unwrap().cursor = cursor;
        let inherited = desktop.inherit_tab("inherited").unwrap();
        assert_eq!(desktop.membership_count(window), 2);
        desktop.detach_tab_window(first, window).unwrap();
        desktop.close_tab(inherited).unwrap();
        assert_eq!(desktop.membership_count(window), 0);
        assert!(desktop.has_buffer_view(buffer));
        assert!(desktop.take_closed_buffer_views().is_empty());
        desktop.attach_tab_window(first, window).unwrap();
        assert_eq!(desktop.window(window).unwrap().viewport.scroll, scroll);
        assert_eq!(desktop.window(window).unwrap().viewport.cursor, cursor);
        desktop.close_window_buffer(window, buffer).unwrap();
        assert!(desktop.window(window).is_none());
        assert!(desktop.buffer(buffer).is_none());
        assert!(desktop.tab(first).unwrap().members.is_empty());
        assert_eq!(desktop.take_closed_buffer_views(), BTreeSet::from([buffer]));
        assert!(desktop.take_closed_buffer_views().is_empty());
    }

    #[test]
    fn protected_closure_and_binding_are_atomic(title in "[a-z]{1,12}") {
        let (mut desktop, tab, window, buffer) = setup();
        let inherited = desktop.inherit_tab("inherited").unwrap();
        let other = desktop.create_buffer(title, String::new());
        let modal = desktop.open_float(tab, other, FloatPlacement {
            modal: true, ..Default::default()
        }, true).unwrap();
        let before = desktop.tabs().cloned().collect::<Vec<_>>();
        let windows = desktop.windows().cloned().collect::<Vec<_>>();
        for result in [desktop.close_window(window),
            desktop.detach_tab_window(tab, window), desktop.close_tab(tab),
            desktop.bind(window, other), desktop.release_buffer_views(buffer)] {
            assert_eq!(result, Err(FrameworkError::ModalBlocked));
        }
        assert_eq!(before, desktop.tabs().cloned().collect::<Vec<_>>());
        assert_eq!(windows, desktop.windows().cloned().collect::<Vec<_>>());
        assert!(desktop.take_closed_buffer_views().is_empty());
        desktop.close_window(modal).unwrap();
        desktop.close_window(window).unwrap();
        assert!(desktop.tab(inherited).unwrap().members.is_empty());
        assert!(desktop.tab(tab).unwrap().members.is_empty());
        assert_eq!(desktop.take_closed_buffer_views(),
            BTreeSet::from([buffer, other]));
    }

    #[test]
    fn explicit_holder_and_other_window_keep_content_alive(title in "[a-z]{1,12}") {
        let (mut desktop, tab, window, buffer) = setup();
        let holder = desktop.retain_buffer(buffer).unwrap();
        let second = desktop.add_tiled(tab, buffer, true).unwrap();
        let background = desktop.create_buffer(title, String::new());
        desktop.set_buffer_tabs(window, Some(vec![buffer, background])).unwrap();
        desktop.close_window(window).unwrap();
        assert!(desktop.buffer(background).is_none());
        assert!(desktop.buffer(buffer).is_some());
        desktop.close_window(second).unwrap();
        assert!(desktop.buffer(buffer).is_some());
        desktop.release_buffer(holder);
        assert!(desktop.buffer(buffer).is_none());
        assert_eq!(desktop.take_closed_buffer_views(),
            BTreeSet::from([buffer, background]));
        desktop.release_buffer(holder);
        assert!(desktop.take_closed_buffer_views().is_empty());
    }
}
