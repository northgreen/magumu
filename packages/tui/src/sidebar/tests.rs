//! 生成目录身份、中文查询和快照更新，核对稳定选择。
use super::*;
use magumu_session_api::{
    Agent,
    collaboration::{Budget, Group},
};
use proptest::prelude::*;

pub(super) fn snapshot(id: Id, name: &str) -> Snapshot {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        id,
        Agent {
            id,
            name: format!("会话{name}"),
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
    snapshot.collaboration.groups.push(Group {
        id,
        name: format!("群组{name}"),
        revision: 0,
        coordinator: id,
        members: vec![],
        member_groups: vec![],
        automatic_rules: vec![],
        automatic_sources: vec![],
        automatic_exclusions: vec![],
        paused: false,
        budget: Budget::default(),
    });
    snapshot
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn colliding_ids_have_distinct_targets(id in 1u64..1_000_000, name in "[a-z]{1,12}") {
        let snapshot = snapshot(id, &name);
        let mut sidebar = Sidebar::default();
        prop_assert_eq!(sidebar.targets(&snapshot), vec![Target::Agent(id), Target::Group(id)]);
        sidebar.tab = Tab::Agents;
        prop_assert_eq!(sidebar.targets(&snapshot), vec![Target::Agent(id)]);
    }
    #[test]
    fn chinese_search_and_refresh_keep_identity(id in 2u64..1_000_000, name in "[a-z]{1,12}") {
        let mut snapshot = snapshot(id, &name);
        let mut sidebar = Sidebar { searching: true, query: "群组".into(), ..Default::default() };
        sidebar.reconcile(&snapshot);
        prop_assert_eq!(sidebar.selected(), Some(Target::Group(id)));
        snapshot.agents.insert(id - 1, Agent { id: id - 1, ..snapshot.agents[&id].clone() });
        sidebar.reconcile(&snapshot);
        prop_assert_eq!(sidebar.selected(), Some(Target::Group(id)));
        prop_assert_eq!(&sidebar.query, "群组");
        prop_assert!(sidebar.searching);
        prop_assert!(sidebar.tab == Tab::Conversations);
    }
    #[test]
    fn empty_result_exit_keeps_window_and_target(id in 1u64..1_000_000, name in "[a-z]{1,12}") {
        let mut ui = Ui::new(snapshot(id, &name));
        ui.sidebar.select(Target::Group(id));
        ui.sidebar.query = "没有匹配项".into();
        ui.sidebar.searching = true;
        ui.sidebar_refresh();
        let windows = ui.desktop.windows().count();
        let focus = ui.desktop.focused();
        ui.sidebar_search_exit().unwrap();
        prop_assert_eq!(ui.desktop.windows().count(), windows);
        prop_assert_eq!(ui.desktop.focused(), focus);
        prop_assert_eq!(ui.sidebar.selected(), Some(Target::Group(id)));
        prop_assert!(ui.sidebar.query.is_empty());
        prop_assert!(!ui.sidebar.searching);
    }
    #[test]
    fn search_exit_opens_selected_group_once(id in 1u64..1_000_000, name in "[a-z]{1,12}") {
        let mut ui = Ui::new(snapshot(id, &name));
        ui.sidebar.searching = true;
        ui.sidebar_move(1).unwrap();
        prop_assert_eq!(ui.sidebar.selected(), Some(Target::Group(id)));
        ui.sidebar_search_exit().unwrap();
        let window = ui.desktop.focused();
        let count = ui.desktop.windows().count();
        ui.sidebar_open(Target::Group(id)).unwrap();
        prop_assert_eq!(ui.desktop.focused(), window);
        prop_assert_eq!(ui.desktop.windows().count(), count);
        prop_assert_eq!(ui.group_mode(), Some("group_edit"));
    }
    #[test]
    fn existing_group_navigation_keeps_draft(id in 1u64..1_000_000, draft in "[a-z]{1,16}") {
        let mut ui = Ui::new(snapshot(id, &draft));
        ui.group_open(id).unwrap();
        ui.insert_text(&draft);
        let input = ui.desktop.focused();
        let count = ui.desktop.windows().count();
        ui.sidebar_open(Target::Group(id)).unwrap();
        prop_assert_eq!(ui.desktop.focused(), input);
        prop_assert_eq!(ui.desktop.windows().count(), count);
        prop_assert_eq!(&ui.pane_ref().unwrap().editor.text, &draft);
    }
    #[test]
    fn default_keyboard_focus_and_geometry(id in 1u64..1_000_000) {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut ui = Ui::new(snapshot(id, &id.to_string()));
        let area = ratatui::layout::Rect::new(0, 0, 160, 60);
        crate::render::prepare(&mut ui, area);
        crate::keys::key_action(&mut ui, KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)).unwrap();
        crate::keys::key_action(&mut ui, KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE)).unwrap();
        prop_assert_eq!(ui.focused_kind(), Some(BufferKind::Agents));
        let window = ui.desktop.focused().unwrap();
        let placement = ui.desktop.arrange(area).into_iter().find(|p| p.window == window).unwrap();
        prop_assert_eq!(placement.area, ratatui::layout::Rect::new(0, 2, 26, 50));
        prop_assert_eq!(ui.desktop.window(window).unwrap().content_rect(placement.area), ratatui::layout::Rect::new(0, 3, 26, 49));
        crate::keys::key_action(&mut ui, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)).unwrap();
        prop_assert!(ui.sidebar.tab == Tab::Agents);
        crate::keys::key_action(&mut ui, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)).unwrap();
        prop_assert!(ui.sidebar.tab == Tab::Conversations);
    }
    #[test]
    fn same_sequence_search_repaints(id in 1u64..1_000_000, name in "[a-z]{1,12}") {
        let mut ui = Ui::new(snapshot(id, &name));
        let area = ratatui::layout::Rect::new(0, 0, 160, 60);
        crate::render::prepare(&mut ui, area);
        let sequence = ui.snapshot.sequence;
        let sidebar = ui.desktop.windows().find(|w| ui.desktop.buffer(w.buffer)
            .unwrap().content.kind == BufferKind::Agents).unwrap().buffer;
        let revision = ui.desktop.buffer(sidebar).unwrap().revision;
        ui.sidebar.searching = true;
        ui.sidebar.query = "没有匹配项".into();
        ui.sidebar_refresh();
        crate::render::prepare(&mut ui, area);
        prop_assert_eq!(ui.snapshot.sequence, sequence);
        prop_assert_ne!(ui.desktop.buffer(sidebar).unwrap().revision, revision);
        let backend = ratatui::backend::TestBackend::new(160, 60);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal.draw(|frame| crate::render::render(frame, &ui)).unwrap();
        let screen = terminal.backend().buffer();
        let text = (0..60).map(|y| (0..26)
            .map(|x| screen[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>().join("\n");
        let visible = text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        prop_assert!(visible.contains("没有匹配的会话"), "{text}");
        prop_assert!(visible.contains("搜索："), "{text}");
        ui.sidebar_search_exit().unwrap();
        crate::render::prepare(&mut ui, area);
        prop_assert_eq!(ui.desktop.buffer(sidebar).unwrap().content.items.len(), 2);
    }
}
