//! 普通会话导航保持引用数量、内容身份及窗口局部阅读状态。
use super::*;
use magumu_session_api::{Agent, Snapshot};
use proptest::prelude::*;

fn snapshot(count: u64) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for id in 0..count {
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
    }
    snapshot
}

fn sidebar_focus_editor(ui: &mut Ui, agent: Id) {
    crate::key_action(ui, crate::keymap::parse_key("Esc").unwrap()).unwrap();
    let rail = ui
        .desktop
        .windows()
        .find(|window| {
            ui.desktop.buffer(window.buffer).unwrap().content.kind
                == BufferKind::Agents
        })
        .unwrap()
        .id;
    ui.focus_window(rail).unwrap();
    ui.sidebar_select(0).unwrap();
    ui.sidebar.searching = true;
    ui.sidebar.query = format!("agent-{agent}");
    ui.sidebar_refresh();
    ui.sidebar_search_exit().unwrap();
    ui.focus_editor().unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn split_navigation_keeps_conversation_mail_and_input_on_one_agent(
        count in 2u64..10,
        index in 1usize..100,
        start_mail in any::<bool>(),
    ) {
        let mut ui = Ui::new(snapshot(count));
        let main = ui.default_view_window.unwrap();
        let input = ui.default_input_window.unwrap();
        let selected = 1 + index as Id % (count - 1);
        ui.select_buffer_tab(main, if start_mail { 4 } else { 0 }).unwrap();
        let original = ui.desktop.window(main).unwrap().clone();
        let split = ui.split_focused(Axis::Horizontal).unwrap();
        ui.select_agent(selected as usize, false).unwrap();
        let tabs = ui.desktop.window(split).unwrap().buffer_tabs.clone()
            .unwrap();
        prop_assert_eq!(tabs.len(), 5);
        prop_assert_eq!(tabs[0], ui.agent_buffers[&selected].conversation);
        prop_assert_eq!(tabs[4], ui.agent_buffers[&selected].mail);
        prop_assert_eq!(ui.desktop.window(main), Some(&original));
        ui.select_buffer_tab(split, if start_mail { 0 } else { 4 }).unwrap();
        prop_assert_eq!(ui.focused_agent(), Some(selected));
        prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
            ui.agent_buffers[&selected].editor);
    }

    #[test]
    fn mail_navigation_tracks_agent_without_growing_tabs(
        count in 2u64..10,
        switches in prop::collection::vec(any::<usize>(), 20..60),
    ) {
        let mut ui = Ui::new(snapshot(count));
        let main = ui.default_view_window.unwrap();
        let input = ui.default_input_window.unwrap();
        ui.select_buffer_tab(main, 4).unwrap();
        let other = ui.split_focused(Axis::Horizontal).unwrap();
        let original = ui.desktop.window(other).unwrap().buffer;
        ui.focus_window(input).unwrap();
        for index in switches {
            let index = index % count as usize;
            let focus = if index.is_multiple_of(2) { main } else { input };
            ui.focus_window(focus).unwrap();
            ui.select_agent(index, false).unwrap();
            let buffers = ui.agent_buffers[&(index as Id)];
            prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
                buffers.editor);
            let view = ui.desktop.window(main).unwrap();
            prop_assert_eq!(view.buffer, buffers.mail);
            prop_assert_eq!(view.buffer_tabs.as_ref().unwrap().len(), 5);
            prop_assert_eq!(view.buffer_tabs.as_ref().unwrap()[0],
                buffers.conversation);
            prop_assert_eq!(ui.desktop.window(other).unwrap().buffer, original);
        }
        ui.focus_window(main).unwrap();
        ui.focus_editor().unwrap();
        prop_assert_eq!(ui.desktop.focused(), Some(input));
        ui.select_agent(0, true).unwrap();
        let view = ui.desktop.window(main).unwrap();
        prop_assert_eq!(view.buffer, ui.agent_buffers[&0].conversation);
        prop_assert_eq!(view.buffer_tabs.as_ref().unwrap()[4],
            ui.agent_buffers[&0].mail);
        prop_assert_eq!(view.buffer_tabs.as_ref().unwrap().len(), 5);
    }

    #[test]
    fn directory_selection_updates_visible_input_and_submit_target(
        count in 2u64..10,
        index in 1usize..100,
        draft in "[a-z中]{2,30}",
    ) {
        let mut ui = Ui::new(snapshot(count));
        let input = ui.default_input_window.unwrap();
        let selected = 1 + index as u64 % (count - 1);
        ui.insert_text(&draft);
        ui.select_agent(selected as usize, true).unwrap();
        prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
            ui.agent_buffers[&selected].editor);

        // 直接聚焦已显示的输入窗口，核对发送目标与草稿归属。
        ui.focus_window(input).unwrap();
        prop_assert!(ui.pane_ref().unwrap().editor.text.is_empty());
        ui.insert_text(&draft);
        let command = crate::key_action(&mut ui,
            crate::keymap::parse_key("Enter").unwrap()).unwrap();
        prop_assert!(matches!(command,
            Some(magumu_session_api::Command::SendMessage {
                agent, ref text, ..
            }) if agent == selected && text == &draft),
            "提交应属于当前显示的Agent并保留正文");
        ui.select_agent(0, true).unwrap();
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, &draft);
    }

    #[test]
    fn session_tabs_navigation_keeps_slots_and_explicit_tabs(
        count in 3u64..12,
        switches in prop::collection::vec(any::<usize>(), 100..250),
        scroll in 0u16..1000,
        cross_tab in any::<bool>(),
        bootstrap in any::<bool>(),
        explicit in any::<bool>(),
    ) {
        let data = snapshot(count);
        let mut ui = Ui::new(if bootstrap {
            Snapshot::default()
        } else { data.clone() });
        if bootstrap { ui.update(data.clone()); }
        let main = ui.default_view_window.unwrap();
        let input = ui.desktop.focused().unwrap();
        let first = ui.agent_buffers[&0].conversation;
        let extra = ui.agent_buffers[&(count - 1)].conversation;
        let original = ui.desktop.window(main).unwrap()
            .buffer_tabs.clone().unwrap();
        ui.desktop.viewport_mut(main).unwrap().scroll = scroll;
        let selection = OutputSelection {
            mode: OutputMode::Visual,
            buffer: Some(first),
            head: SourcePoint { line: 2, byte: 3 },
            ..Default::default()
        };
        *ui.desktop.output_selection_mut(main).unwrap() = selection.clone();
        let anchor = ReadingAnchor {
            line: usize::from(scroll), row: 2, page: 0,
            mapped_scroll: scroll,
        };
        ui.desktop.set_reading_anchor(main, anchor.clone());
        if explicit {
            ui.bind_window(main, extra).unwrap();
            ui.bind_window(main, first).unwrap();
        }
        if cross_tab {
            ui.new_tab().unwrap();
            ui.desktop.detach_tab_window(
                ui.desktop.active_tab().unwrap(), main,
            ).unwrap();
        }
        let active = ui.desktop.active_tab();
        let focus = ui.desktop.focused();
        let layout = ui.desktop.arrange(
            ratatui::layout::Rect::new(0, 0, 120, 40),
        );
        let identities = ui.agent_buffers.iter()
            .map(|(id, b)| (*id, b.conversation, b.editor))
            .collect::<Vec<_>>();
        for index in switches {
            ui.select_view(View::Tasks).unwrap();
            ui.select_agent(index % count as usize, true).unwrap();
            let window = ui.desktop.window(main).unwrap();
            let tabs = window.buffer_tabs.as_ref().unwrap();
            prop_assert_eq!(tabs.len(), if explicit { 6 } else { 5 });
            if explicit { prop_assert_eq!(tabs.last(), Some(&extra)); }
            prop_assert_eq!(&tabs[1..4], &original[1..4]);
            prop_assert_eq!(ui.desktop.focused(), focus);
            prop_assert_eq!(ui.desktop.active_tab(), active);
            prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
                ui.agent_buffers[&(index as Id % count)].editor);
            ui.update(data.clone());
            prop_assert_eq!(ui.desktop.window(main).unwrap()
                .buffer_tabs.as_ref().unwrap().len(),
                 if explicit { 6 } else { 5 });
        }
        ui.select_agent(0, true).unwrap();
        prop_assert_eq!(ui.desktop.window(main).unwrap().viewport.scroll, scroll);
        prop_assert_eq!(&ui.desktop.window(main).unwrap().output_selection,
            &selection);
        prop_assert_eq!(&ui.desktop.window(main).unwrap().reading_anchor,
            &Some(anchor));
        prop_assert_eq!(ui.agent_buffers.iter()
            .map(|(id, b)| (*id, b.conversation, b.editor))
            .collect::<Vec<_>>(), identities);
        prop_assert_eq!(ui.desktop.arrange(
            ratatui::layout::Rect::new(0, 0, 120, 40),
        ).iter().map(|p| (p.window, p.area)).collect::<Vec<_>>(),
            layout.iter().map(|p| (p.window, p.area)).collect::<Vec<_>>());
    }

    #[test]
    fn session_tabs_editor_roundtrip_keeps_draft_and_view(
        count in 2u64..10,
        switches in prop::collection::vec(any::<usize>(), 100..200),
        draft in "[a-z中]{2,30}",
        scroll in 0u16..500,
    ) {
        let mut ui = Ui::new(snapshot(count));
        let input = ui.desktop.focused().unwrap();
        let first = ui.agent_buffers[&0].editor;
        ui.pane().editor.text = draft.clone();
        ui.pane().editor.cursor = draft.len();
        ui.desktop.viewport_mut(input).unwrap().scroll = scroll;
        ui.desktop.viewport_mut(input).unwrap().selection = 3;
        // 候选选择是编辑视口的焦点缓存。
        ui.pane().completion.selected = 3;
        let other = ui.split_focused(Axis::Horizontal).unwrap();
        ui.focus_window(input).unwrap();
        for index in switches {
            ui.select_agent(index % count as usize, false).unwrap();
            let window = ui.desktop.window(input).unwrap();
            prop_assert_eq!(window.buffer_tabs.as_ref().map_or(
                1, Vec::len), 1);
            prop_assert_eq!(ui.desktop.window(other).unwrap().buffer, first);
            prop_assert_eq!(ui.desktop.window(
                ui.default_view_window.unwrap()).unwrap().buffer,
                ui.agent_buffers[&(index as Id % count)].conversation);
        }
        ui.select_agent(0, false).unwrap();
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, &draft);
        prop_assert_eq!(ui.pane_ref().unwrap().editor.cursor, draft.len());
        let view = &ui.desktop.window(input).unwrap().viewport;
        prop_assert_eq!(view.scroll, scroll);
        prop_assert_eq!(view.selection, 3);
    }

    #[test]
    fn session_tabs_closed_default_fails_without_changes(count in 2u64..10) {
        let mut ui = Ui::new(snapshot(count));
        let main = ui.default_view_window.unwrap();
        ui.desktop.close_window(main).unwrap();
        let windows = ui.desktop.windows().cloned().collect::<Vec<_>>();
        prop_assert!(matches!(ui.select_agent(1, true),
            Err(Error::InvalidTransition(_))));
        prop_assert_eq!(ui.desktop.windows().cloned().collect::<Vec<_>>(),
            windows);
    }

    #[test]
    fn session_tabs_retired_agent_releases_only_cached_content(
        count in 3u64..12,
        draft in "[a-z中]{2,30}",
    ) {
        let mut ui = Ui::new(snapshot(count));
        let main = ui.default_view_window.unwrap();
        let retired = count - 1;
        let conversation = ui.agent_buffers[&retired].conversation;
        let editor = ui.agent_buffers[&retired].editor;
        let input = ui.desktop.focused().unwrap();
        ui.pane().editor.text = draft.clone();
        ui.select_agent(retired as usize, false).unwrap();
        ui.select_agent(0, false).unwrap();
        ui.select_agent(retired as usize, true).unwrap();
        ui.select_agent(0, true).unwrap();
        prop_assert!(ui.desktop.has_buffer_view(conversation));
        prop_assert!(ui.desktop.has_buffer_view(editor));
        ui.update(snapshot(count - 1));
        prop_assert!(ui.desktop.buffer(conversation).is_none());
        prop_assert!(ui.desktop.buffer(editor).is_none());
        prop_assert_eq!(ui.desktop.window(main).unwrap().buffer,
            ui.agent_buffers[&0].conversation);
        prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
            ui.agent_buffers[&0].editor);
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, &draft);
    }

    #[test]
    fn session_tabs_sidebar_focus_editor_escape_roundtrip(
        count in 4u64..9,
        draft in "[a-z]{3,20}",
        visits in prop::collection::vec(any::<usize>(), 12..40),
    ) {
        let mut ui = Ui::new(snapshot(count));
        let input = ui.default_input_window.unwrap();
        let identities = ui.agent_buffers.iter()
            .map(|(id, buffers)| (*id, buffers.editor))
            .collect::<std::collections::BTreeMap<_, _>>();
        for agent in 1..count {
            sidebar_focus_editor(&mut ui, agent);
            prop_assert_eq!(ui.desktop.focused(), Some(input));
            ui.pane().editor.text = format!("{draft}-{agent}");
            ui.pane().editor.cursor = ui.pane_ref().unwrap().editor.text.len();
        }
        crate::key_action(&mut ui,
            crate::keymap::parse_key("Esc").unwrap()).unwrap();
        let first_tab = ui.desktop.active_tab().unwrap();
        ui.new_tab().unwrap();
        ui.desktop.select_tab(first_tab).unwrap();
        ui.sync_focus();
        for agent in (1..count).chain(visits.into_iter()
            .map(|index| 1 + index as u64 % (count - 1)))
        {
            sidebar_focus_editor(&mut ui, agent);
            prop_assert_eq!(ui.desktop.focused(), Some(input));
            prop_assert_eq!(ui.desktop.window(input).unwrap().buffer,
                identities[&agent]);
            prop_assert_eq!(&ui.pane_ref().unwrap().editor.text,
                &format!("{draft}-{agent}"));
            prop_assert_eq!(ui.desktop.window(input).unwrap()
                .buffer_tabs.as_ref().unwrap().len(), 1);
        }
        prop_assert_eq!(ui.desktop.windows().count(), 5);
    }
}
