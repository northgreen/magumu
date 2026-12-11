//! 启动交接按生成身份与焦点组合验证内容引用和草稿的连续性。
use super::*;
use magumu_session_api::{Agent, Snapshot};
use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

fn snapshot(id: Id) -> Snapshot {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        id,
        Agent {
            id,
            name: format!("agent-{id}"),
            role: String::new(),
            model: String::new(),
            workspace: std::env::temp_dir(),
            session: id,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
            backend: None,
        },
    );
    snapshot
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn bootstrap_binding_preserves_identity(
        id in prop_oneof![Just(0u64), 1u64..100_000],
        glyphs in prop::collection::vec(
            prop::sample::select(vec!["a", "中", "文", "e\u{301}", "👩‍💻", "🇨🇳"]),
            2..20,
        ),
        cursor_index in any::<usize>(),
        focus in 0usize..4,
        cross_tab in any::<bool>(),
        modal in any::<bool>(),
        repeats in 1usize..5,
    ) {
        let mut ui = Ui::new(Snapshot::default());
        let draft = glyphs.concat();
        let pending = ui.bootstrap_buffers.unwrap();
        prop_assert!(ui.agent_buffers.is_empty());
        prop_assert_eq!(ui.focused_agent(), None);
        prop_assert!(matches!(
            ui.command(draft.clone()),
            Err(Error::Unknown(_))
        ));
        let input = ui.desktop.focused().unwrap();
        let main = ui.default_view_window.unwrap();
        ui.pane().editor.text = draft.clone();
        let config = serde_json::from_value(serde_json::json!({
            "buffers": [{"buffer": "builtin.editor.0", "mode": "vim"}]
        })).unwrap();
        ui.configure_keymap(config).unwrap();
        let positions = draft.grapheme_indices(true)
            .map(|(byte, _)| byte).collect::<Vec<_>>();
        ui.pane().editor.cursor = positions[cursor_index % positions.len()];
        for name in ["v", "l"] {
            let key = crate::keymap::parse_key(name).unwrap();
            crate::key_action(&mut ui, key).unwrap();
        }
        let cursor = ui.pane().editor.cursor;
        prop_assert!(draft.is_char_boundary(cursor));
        let selection = ui.vim_views[&(input, pending.editor)]
            .selection(&ui.pane_ref().unwrap().editor);
        prop_assert!(!selection.is_empty());
        prop_assert!(draft.is_char_boundary(selection.start));
        prop_assert!(draft.is_char_boundary(selection.end));
        let selected_text = draft[selection.clone()].to_owned();
        ui.save_cursor();
        let before = ui.desktop.window(main).unwrap().buffer_tabs.clone();
        let windows = ui.desktop.windows().filter(|w| w.focusable)
            .map(|w| w.id).collect::<Vec<_>>();
        if cross_tab {
            ui.new_tab().unwrap();
        }
        if focus == 3 {
            ui.select_view(View::Tasks).unwrap();
        }
        ui.focus_window(windows[focus % windows.len()]).unwrap();
        if modal {
            let tab = ui.desktop.active_tab().unwrap();
            let shared = ui.shared_buffers[&(BufferKind::Inbox as u8)];
            ui.desktop.open_float(tab, shared, FloatPlacement {
                modal: true,
                ..Default::default()
            }, true).unwrap();
        }
        let focused = ui.desktop.focused();
        let active = ui.desktop.active_tab();
        let views = ui.desktop.windows().cloned().collect::<Vec<_>>();
        let count = ui.desktop.buffers().count();
        for _ in 0..repeats {
            ui.update(snapshot(id));
        }
        prop_assert!(ui.bootstrap_buffers.is_none());
        prop_assert_eq!(ui.agent_buffers.len(), 1);
        prop_assert_eq!(ui.agent_buffers[&id].editor, pending.editor);
        prop_assert_eq!(ui.agent_buffers[&id].mail, pending.mail);
        prop_assert_eq!(ui.desktop.buffer(pending.mail).unwrap()
            .content.agent, Some(id));
        prop_assert_eq!(
            ui.agent_buffers[&id].conversation,
            pending.conversation
        );
        prop_assert_eq!(ui.desktop.buffers().count(), count);
        prop_assert_eq!(ui.desktop.focused(), focused);
        prop_assert_eq!(ui.desktop.active_tab(), active);
        prop_assert_eq!(ui.default_view_window, Some(main));
        prop_assert_eq!(
            ui.desktop.window(main).unwrap().buffer_tabs.clone(),
            before
        );
        prop_assert_eq!(
            ui.desktop.windows().cloned().collect::<Vec<_>>(),
            views
        );
        let buffer = ui.desktop.buffer(pending.editor).unwrap();
        let pane = buffer.content.pane.as_ref().unwrap();
        prop_assert_eq!(&pane.editor.text, &draft);
        prop_assert_eq!(pane.editor.cursor, cursor);
        prop_assert_eq!(
            ui.desktop.window(input).unwrap().viewport.cursor,
            cursor
        );
        prop_assert_eq!(buffer.content.agent, Some(id));
        let state = &ui.vim_views[&(input, pending.editor)];
        prop_assert_eq!(state.mode, crate::vim::Mode::Visual);
        let adopted_selection = state.selection(&pane.editor);
        prop_assert_eq!(&adopted_selection, &selection);
        prop_assert!(!adopted_selection.is_empty());
        prop_assert_eq!(
            &pane.editor.text[adopted_selection],
            selected_text
        );
        prop_assert_eq!(ui.window_agents.get(&main), Some(&id));
    }

    #[test]
    fn bootstrap_binding_keeps_real_tabs(id in 0u64..100_000) {
        let mut ui = Ui::new(snapshot(id));
        prop_assert!(ui.bootstrap_buffers.is_none());
        prop_assert_eq!(ui.agent_buffers.len(), 1);
        let main = ui.default_view_window.unwrap();
        let other = id + 1;
        let mut next = snapshot(id);
        next.agents.extend(snapshot(other).agents);
        ui.update(next.clone());
        ui.bind_window(main, ui.agent_buffers[&other].conversation).unwrap();
        let tabs = ui.desktop.window(main).unwrap().buffer_tabs.clone();
        for _ in 0..3 {
            ui.update(next.clone());
        }
        prop_assert_eq!(
            ui.desktop.window(main).unwrap().buffer_tabs.clone(),
            tabs
        );
        prop_assert_eq!(
            ui.desktop.window(main).unwrap().buffer,
            ui.agent_buffers[&other].conversation
        );
    }
}
