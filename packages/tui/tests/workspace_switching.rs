use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_tui::{BufferKind, Ui, View, framework::*, key_action, prepare};
use proptest::prelude::*;
use ratatui::layout::Rect;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn shared_reader_round_trip_preserves_wrapped_source_offset(
        narrow in 28u16..48, wide in 120u16..160,
        source_row in 4u16..8,
    ) {
        let mut ui = Ui::new(Default::default());
        let first_tab = ui.desktop.active_tab().unwrap();
        let original = ui.desktop.focused().unwrap();
        let original_buffer = ui.desktop.window(original).unwrap().buffer;
        let mut content = ui.desktop.buffer(original_buffer).unwrap()
            .content.clone();
        content.kind = BufferKind::Extension;
        content.pane = None;
        content.lines = std::iter::once(magumu_tui::scene::text::Line::raw(
            "x".repeat(usize::from(narrow) * 24),
        )).chain((0..100).map(|line| {
            magumu_tui::scene::text::Line::raw(format!("line {line}"))
        })).collect();
        let buffer = ui.desktop.create_buffer("source reader", content);
        let window = ui.desktop.add_tiled(first_tab, buffer, true).unwrap();
        ui.focus_window(window).unwrap();
        prepare(&mut ui, Rect::new(0, 0, narrow, 30));
        let view = ui.desktop.viewport_mut(window).unwrap();
        view.scroll = source_row;
        view.follow = false;
        prepare(&mut ui, Rect::new(0, 0, narrow, 30));
        let before = ui.desktop.window(window).unwrap().viewport.scroll;
        assert_eq!(before, source_row);
        ui.new_tab().unwrap();
        let second_tab = ui.desktop.active_tab().unwrap();
        ui.desktop.set_float(window, FloatPlacement {
            width: Dimension::Percent(100),
            height: Dimension::Percent(80),
            ..Default::default()
        }).unwrap();
        for _ in 0..3 {
            prepare(&mut ui, Rect::new(0, 0, wide, 30));
            ui.desktop.select_tab(first_tab).unwrap();
            prepare(&mut ui, Rect::new(0, 0, narrow, 30));
            assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll,
                before, "shared source offset drifted after geometry round trip");
            ui.desktop.select_tab(second_tab).unwrap();
        }
        ui.bind_window(window, original_buffer).unwrap();
        ui.bind_window(window, buffer).unwrap();
        ui.desktop.select_tab(first_tab).unwrap();
        prepare(&mut ui, Rect::new(0, 0, narrow, 30));
        assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll, before);
    }
    #[test]
    fn shortcuts_bind_only_the_default_window_and_preserve_layout(
        draft in "[a-z中]{1,24}", axis_vertical in any::<bool>(),
    ) {
        let mut ui = Ui::new(Default::default());
        assert_eq!(ui.desktop.tabs().count(), 1);
        let session = ui.desktop.windows().find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Conversation
        }).unwrap().id;
        let session_buffers = ui.desktop.window(session).unwrap()
            .buffer_tabs.clone().unwrap();
        assert_eq!(session_buffers.len(), 5);
        let kinds = session_buffers.iter().map(|id|
            ui.desktop.buffer(*id).unwrap().content.kind).collect::<Vec<_>>();
        assert_eq!(kinds, vec![BufferKind::Conversation, BufferKind::Tasks,
            BufferKind::Inbox, BufferKind::Runtime, BufferKind::Mail]);
        ui.insert_text(&draft);
        let editor = ui.desktop.focused().unwrap();
        let editor_buffer = ui.desktop.window(editor).unwrap().buffer;
        let other = ui.split_focused(if axis_vertical {
            Axis::Vertical
        } else { Axis::Horizontal }).unwrap();
        let sidebar = ui.desktop.windows().find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Agents
        }).unwrap().id;
        for focus in [editor, other, sidebar, session] {
            ui.focus_window(focus).unwrap();
            let previous = ui.desktop.windows().filter(|w| w.id != session)
                .cloned().collect::<Vec<_>>();
            let tab = ui.desktop.active_tab().unwrap();
            let layout = ui.desktop.tab(tab).unwrap().clone();
            for (digit, kind) in [
                ('1', BufferKind::Conversation),
                ('2', BufferKind::Tasks),
                ('3', BufferKind::Inbox),
                ('4', BufferKind::Runtime),
            ] {
                assert!(key_action(&mut ui, KeyEvent::new(
                    KeyCode::Char(digit), KeyModifiers::ALT)).unwrap().is_none());
                let target = ui.desktop.window(session).unwrap().buffer;
                assert_eq!(ui.desktop.buffer(target).unwrap().content.kind,
                    kind);
                assert_eq!(ui.desktop.active_tab(), Some(tab));
                assert_eq!(ui.desktop.focused(), Some(focus));
                assert_eq!(ui.desktop.tab(tab), Some(&layout));
                assert_eq!(ui.desktop.windows().filter(|w| w.id != session)
                    .cloned().collect::<Vec<_>>(), previous);
            }
        }
        ui.focus_window(editor).unwrap();
        assert_eq!(ui.desktop.window(editor).unwrap().buffer, editor_buffer);
        assert_eq!(ui.pane().editor.text, draft);
    }

    #[test]
    fn default_target_survives_detach_and_rejects_destroy_atomically(
        digit in 1u8..5,
    ) {
        let mut ui = Ui::new(Default::default());
        let target = ui.desktop.windows().find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Conversation
        }).unwrap().id;
        let first_tab = ui.desktop.active_tab().unwrap();
        let input = ui.desktop.focused().unwrap();
        ui.new_tab().unwrap();
        let current_tab = ui.desktop.active_tab().unwrap();
        ui.desktop.detach_tab_window(current_tab, target).unwrap();
        let layout = ui.desktop.tab(current_tab).unwrap().clone();
        let view = match digit {
            1 => View::Agents,
            2 => View::Tasks,
            3 => View::Inbox,
            _ => View::Components,
        };
        ui.select_view(view).unwrap();
        assert_eq!(ui.desktop.active_tab(), Some(current_tab));
        assert_eq!(ui.desktop.focused(), Some(input));
        assert_eq!(ui.desktop.tab(current_tab), Some(&layout));
        assert!(ui.desktop.member(current_tab, target).is_none());
        ui.desktop.detach_tab_window(first_tab, target).unwrap();
        assert_eq!(ui.desktop.membership_count(target), 0);
        ui.select_view(view).unwrap();
        assert_eq!(ui.desktop.membership_count(target), 0);
        ui.desktop.close_window(target).unwrap();
        let windows = ui.desktop.windows().cloned().collect::<Vec<_>>();
        let buffers = ui.desktop.buffers().count();
        for digit in ['1', '2', '3', '4'] {
            let error = key_action(&mut ui, KeyEvent::new(
                KeyCode::Char(digit), KeyModifiers::ALT)).unwrap_err();
            assert!(matches!(error, magumu_session_api::Error::InvalidTransition(
                ref message) if message.contains("默认业务视图窗口")));
            assert_eq!(ui.desktop.windows().cloned().collect::<Vec<_>>(),
                windows);
            assert_eq!(ui.desktop.buffers().count(), buffers);
            assert_eq!(ui.desktop.tab(current_tab), Some(&layout));
            assert_eq!(ui.desktop.focused(), Some(input));
        }
    }

    #[test]
    fn shared_windows_keep_views_across_tabs_and_local_geometry(
        width in 35u16..100, height in 12u16..40, scroll in 0u16..100,
    ) {
        let mut ui = Ui::new(Default::default());
        let first_tab = ui.desktop.active_tab().unwrap();
        let window = ui.desktop.focused().unwrap();
        let buffer = ui.desktop.window(window).unwrap().buffer;
        ui.insert_text("shared draft");
        ui.new_tab().unwrap();
        let second_tab = ui.desktop.active_tab().unwrap();
        assert_ne!(first_tab, second_tab);
        assert_eq!(ui.desktop.focused(), Some(window));
        assert_eq!(ui.desktop.membership_count(window), 2);
        ui.desktop.viewport_mut(window).unwrap().scroll = scroll;
        let tasks = ui.desktop.buffers().find(|b|
            b.content.kind == BufferKind::Tasks).unwrap().id;
        ui.bind_window(window, tasks).unwrap();
        let tasks = ui.desktop.window(window).unwrap().buffer;
        ui.desktop.select_tab(first_tab).unwrap();
        assert_eq!(ui.desktop.window(window).unwrap().buffer, tasks);
        assert_eq!(ui.focused_kind(), Some(BufferKind::Tasks));
        ui.bind_window(window, buffer).unwrap();
        assert_eq!(ui.desktop.window(window).unwrap().viewport.scroll, scroll);
        assert_eq!(ui.pane().editor.text, "shared draft");
        let before = ui.desktop.tab(first_tab).unwrap().clone();
        ui.desktop.set_float(window, FloatPlacement::default()).unwrap();
        assert_eq!(ui.desktop.tab(second_tab).unwrap().layout, before.layout);
        prepare(&mut ui, Rect::new(0, 0, width, height));
        ui.desktop.select_tab(second_tab).unwrap();
        prepare(&mut ui, Rect::new(0, 0, 120, 40));
        assert_eq!(ui.desktop.focused(), Some(window));
        assert!(matches!(ui.desktop.active_member(window).unwrap().mode,
            WindowMode::Tiled));
        assert_eq!(ui.pane().editor.text, "shared draft");
    }
}
