use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_orchestration::{
    Agent, Command, Interaction, InteractionKind, Message, Session, Snapshot,
};
use magumu_tui::framework::*;
use magumu_tui::{BufferKind, Editor, Ui, View, key_action, prepare, render};
use ratatui::{Terminal, backend::TestBackend};
fn ui() -> Ui {
    let mut snapshot = Snapshot::default();
    for id in [1, 2] {
        snapshot.agents.insert(
            id,
            Agent {
                backend: None,
                id,
                name: format!("agent{id}"),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: ".".into(),
                session: id,
                current: None,
                queue: vec![],
                revision: 0,
                enabled: true,
            },
        );
        snapshot.sessions.insert(
            id,
            Session {
                recovery: magumu_orchestration::RecoveryState::default(),
                id,
                messages: vec![Message::text(
                    "assistant",
                    "long history line\n".repeat(200),
                )],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
    }
    Ui::new(snapshot)
}
fn press(ui: &mut Ui, code: KeyCode) -> Option<Command> {
    key_action(ui, KeyEvent::new(code, KeyModifiers::NONE)).unwrap()
}
fn conversation(ui: &Ui) -> WindowId {
    ui.desktop
        .windows()
        .find(|w| {
            ui.desktop.active_member(w.id).is_some()
                && ui.desktop.buffer(w.buffer).unwrap().content.kind
                    == BufferKind::Conversation
        })
        .unwrap()
        .id
}
#[test]
fn switching_one_split_agent_does_not_rebind_the_other_conversation() {
    let mut ui = ui();
    let original = conversation(&ui);
    ui.focus_window(original).unwrap();
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    let original_buffer = ui.desktop.window(original).unwrap().buffer;
    ui.navigate_agent(1);
    assert_eq!(ui.desktop.window(original).unwrap().buffer, original_buffer);
    assert_eq!(
        ui.desktop.buffer(original_buffer).unwrap().content.agent,
        Some(1)
    );
    assert_eq!(
        ui.desktop
            .buffer(ui.desktop.window(second).unwrap().buffer)
            .unwrap()
            .content
            .agent,
        Some(2)
    );
    ui.focus_editor().unwrap();
    assert_eq!(ui.agent().unwrap().id, 2);
    assert_eq!(ui.focused_kind(), Some(BufferKind::Editor));
}
#[test]
fn shared_business_buffers_keep_each_windows_agent_context() {
    let mut ui = ui();
    let first = conversation(&ui);
    ui.focus_window(first).unwrap();
    let first_buffer = ui.desktop.window(first).unwrap().buffer;
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    ui.navigate_agent(1);
    let second_buffer = ui.desktop.window(second).unwrap().buffer;
    assert_ne!(first_buffer, second_buffer);
    for (digit, kind) in [
        ('2', BufferKind::Tasks),
        ('3', BufferKind::Inbox),
        ('4', BufferKind::Runtime),
    ] {
        ui.focus_window(second).unwrap();
        key_action(
            &mut ui,
            KeyEvent::new(KeyCode::Char(digit), KeyModifiers::ALT),
        )
        .unwrap();
        let buffer = ui.desktop.window(first).unwrap().buffer;
        assert_eq!(ui.desktop.buffer(buffer).unwrap().content.kind, kind);
        assert_eq!(ui.desktop.focused(), Some(second));
        assert_eq!(ui.focused_agent(), Some(2));
        key_action(
            &mut ui,
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::ALT),
        )
        .unwrap();
        assert_eq!(ui.desktop.window(first).unwrap().buffer, first_buffer);
        assert_eq!(ui.desktop.window(second).unwrap().buffer, second_buffer);
        ui.select_view(View::Tasks).unwrap();
        ui.focus_window(second).unwrap();
        ui.focus_window(first).unwrap();
        ui.focus_editor().unwrap();
        assert_eq!(ui.focused_kind(), Some(BufferKind::Editor));
        assert_eq!(ui.focused_agent(), Some(1));
    }
}
#[test]
fn modal_questions_can_open_a_child_editor_without_focusing_background() {
    let mut ui = ui();
    let background = ui.desktop.focused().unwrap();
    let modal = ui.open_detail(BufferKind::Inbox, true).unwrap();
    ui.focus_editor().unwrap();
    let child = ui.desktop.focused().unwrap();
    assert_ne!(child, background);
    assert_ne!(child, modal);
    assert!(matches!(&ui.desktop.active_member(child).unwrap().mode,
            WindowMode::Floating(p) if p.anchor == Anchor::Window(modal)));
    assert!(ui.focus_window(background).is_err());
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.desktop.focused(), Some(modal));
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.desktop.focused(), Some(background));
}
#[test]
fn candidate_overlay_is_anchored_and_mouse_acceptance_never_submits() {
    let mut ui = ui();
    let input = ui.desktop.focused().unwrap();
    ui.insert_text("/mo");
    let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
    {
        let area = terminal.get_frame().area();
        prepare(&mut ui, area);
        terminal.draw(|f| render(f, &ui))
    }
    .unwrap();
    let candidate = ui
        .desktop
        .windows()
        .find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Candidates
        })
        .unwrap()
        .id;
    let rect = ui
        .desktop
        .arrange(ratatui::layout::Rect::new(0, 0, 100, 28))
        .into_iter()
        .find(|p| p.window == candidate)
        .unwrap()
        .area;
    assert_eq!(ui.desktop.focused(), Some(input));
    ui.click(rect.x + 2, rect.y + 1).unwrap();
    assert_eq!(ui.desktop.focused(), Some(input));
    assert_eq!(ui.pane().editor.text, "/model ");
    assert!(ui.snapshot.tasks.is_empty());
}
#[test]
fn two_conversation_windows_share_live_content_but_scroll_independently() {
    let mut ui = ui();
    let first = conversation(&ui);
    ui.focus_window(first).unwrap();
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    let buffer = ui.desktop.window(first).unwrap().buffer;
    assert_eq!(ui.desktop.window(second).unwrap().buffer, buffer);
    for (id, scroll) in [(first, 3), (second, 17)] {
        let view = ui.desktop.viewport_mut(id).unwrap();
        view.scroll = scroll;
        view.follow = false;
    }
    let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
    {
        let area = terminal.get_frame().area();
        prepare(&mut ui, area);
        terminal.draw(|f| render(f, &ui))
    }
    .unwrap();
    assert_eq!(ui.desktop.window(first).unwrap().viewport.scroll, 3);
    assert_eq!(ui.desktop.window(second).unwrap().viewport.scroll, 17);
    let mut snapshot = ui.snapshot.clone();
    snapshot.sequence += 1;
    snapshot
        .sessions
        .get_mut(&1)
        .unwrap()
        .messages
        .push(Message::text("assistant", "UPDATED_SHARED_BUFFER"));
    ui.update(snapshot);
    {
        let area = terminal.get_frame().area();
        prepare(&mut ui, area);
        terminal.draw(|f| render(f, &ui))
    }
    .unwrap();
    assert!(
        ui.desktop
            .buffer(buffer)
            .unwrap()
            .content
            .text()
            .contains("UPDATED_SHARED_BUFFER")
    );
    ui.close_focused().unwrap();
    assert_eq!(ui.desktop.focused(), Some(first));
    assert!(ui.desktop.buffer(buffer).is_some());
}
#[test]
fn shared_editor_text_preserves_separate_cursors_and_unicode_edits() {
    let mut ui = ui();
    let first = ui.desktop.focused().unwrap();
    ui.insert_text("中文draft");
    let second = ui.split_focused(Axis::Vertical).unwrap();
    let buffer = ui.desktop.window(first).unwrap().buffer;
    press(&mut ui, KeyCode::Left);
    let second_cursor = ui.pane().editor.cursor;
    ui.focus_window(first).unwrap();
    assert_eq!(ui.pane().editor.cursor, "中文draft".len());
    ui.insert_text("!");
    assert_eq!(
        ui.desktop.window(second).unwrap().viewport.cursor,
        second_cursor
    );
    assert_eq!(
        ui.desktop.window(first).unwrap().buffer,
        ui.desktop.window(second).unwrap().buffer
    );
    ui.focus_window(second).unwrap();
    assert_eq!(ui.pane().editor.cursor, second_cursor);
    assert_eq!(ui.pane().editor.text, "中文draft!");
    ui.close_focused().unwrap();
    assert_eq!(ui.desktop.focused(), Some(first));
    assert!(
        ui.desktop
            .buffer(buffer)
            .unwrap()
            .content
            .pane
            .as_ref()
            .unwrap()
            .editor
            .text
            .contains('!')
    );
}
#[test]
fn read_only_floating_views_do_not_modify_the_shared_editor() {
    let mut ui = ui();
    let input = ui.desktop.focused().unwrap();
    ui.insert_text("unsent draft");
    let float = ui.open_detail(BufferKind::Tools, false).unwrap();
    for c in "wrong target".chars() {
        press(&mut ui, KeyCode::Char(c));
    }
    assert_eq!(ui.pane().editor.text, "unsent draft");
    press(&mut ui, KeyCode::PageDown);
    assert_eq!(
        ui.desktop.window(float).unwrap().viewport.scroll,
        0,
        "空工具详情不应滚出空白区域"
    );
    assert_eq!(ui.desktop.window(input).unwrap().viewport.scroll, 0);
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.desktop.focused(), Some(input));
    assert_eq!(ui.pane().editor.text, "unsent draft");
}
#[test]
fn modal_approval_routes_answer_and_blocks_background_switching() {
    let mut ui = ui();
    ui.snapshot.interactions.insert(
        99,
        Interaction {
            id: 99,
            agent: 1,
            task: 3,
            run: 4,
            lease: 1,
            kind: InteractionKind::Approval {
                tool: "process.exec".into(),
                arguments: serde_json::json!({"program":"test"}),
            },
            answer: None,
            expired: false,
        },
    );
    let input = ui.desktop.focused().unwrap();
    ui.open_detail(BufferKind::Inbox, true).unwrap();
    let windows = ui.desktop.windows().cloned().collect::<Vec<_>>();
    let buffers = ui.desktop.buffers().count();
    assert!(ui.select_view(View::Tasks).is_err());
    assert_eq!(ui.desktop.windows().cloned().collect::<Vec<_>>(), windows);
    assert_eq!(ui.desktop.buffers().count(), buffers);
    assert!(ui.focus_window(input).is_err());
    assert!(
        matches!(press(&mut ui,KeyCode::Char('y')),Some(Command::Answer{interaction:99,answer}) if answer=="allow")
    );
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.desktop.focused(), Some(input));
}
#[test]
fn inbox_shortcuts_answer_selected_resource_and_preserve_draft_focus() {
    for modal in [false, true] {
        for (kind, yes, no) in [
            (
                InteractionKind::Question {
                    question: "资源准入".into(),
                    options: vec![
                        "allow_once".into(),
                        "recheck".into(),
                        "deny".into(),
                    ],
                },
                Some("allow_once"),
                Some("deny"),
            ),
            (
                InteractionKind::Approval {
                    tool: "process.exec".into(),
                    arguments: serde_json::json!({}),
                },
                Some("allow"),
                Some("deny"),
            ),
            (
                InteractionKind::Question {
                    question: "自由问答".into(),
                    options: vec![],
                },
                None,
                None,
            ),
        ] {
            let mut ui = ui();
            ui.insert_text("unsent draft");
            let input = ui.desktop.focused().unwrap();
            key_action(
                &mut ui,
                KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT),
            )
            .unwrap();
            assert_eq!(ui.desktop.focused(), Some(input));
            for id in [99, 100] {
                ui.snapshot.interactions.insert(
                    id,
                    Interaction {
                        id,
                        agent: 1,
                        task: 3,
                        run: 4,
                        lease: 1,
                        kind: kind.clone(),
                        answer: None,
                        expired: false,
                    },
                );
            }
            ui.open_detail(BufferKind::Inbox, modal).unwrap();
            let inbox = ui.desktop.focused();
            press(&mut ui, KeyCode::Down);
            for (key, expected) in [('y', yes), ('n', no)] {
                let command = press(&mut ui, KeyCode::Char(key));
                match expected {
                    Some(expected) => assert!(matches!(command,
                        Some(Command::Answer { interaction: 100, answer })
                            if answer == expected)),
                    None => {
                        assert!(command.is_none());
                        assert!(ui.message.contains("/answer 100"));
                    }
                }
                assert_eq!(ui.desktop.focused(), inbox);
            }
            press(&mut ui, KeyCode::Esc);
            assert_eq!(ui.desktop.focused(), Some(input));
            assert_eq!(ui.pane().editor.text, "unsent draft");
        }
    }
}
#[test]
fn tabs_and_agent_switches_retain_drafts_and_layouts() {
    let mut ui = ui();
    ui.insert_text("first draft");
    ui.navigate_agent(1);
    ui.insert_text("second draft");
    ui.navigate_agent(-1);
    assert_eq!(ui.pane().editor.text, "first draft");
    assert_eq!(ui.pane().editor.cursor, "first draft".len());
    let original = ui.desktop.active_tab().unwrap();
    let input = ui.desktop.focused().unwrap();
    ui.new_tab().unwrap();
    let new = ui.desktop.active_tab().unwrap();
    assert_ne!(new, original);
    assert_eq!(
        ui.desktop
            .window(ui.desktop.focused().unwrap())
            .unwrap()
            .buffer,
        ui.desktop.window(input).unwrap().buffer
    );
    ui.split_focused(Axis::Horizontal).unwrap();
    ui.desktop.select_tab(original).unwrap();
    ui.focus_window(input).unwrap();
    assert_eq!(ui.pane().editor.text, "first draft");
    assert_ne!(
        ui.desktop.tab(new).unwrap().layout,
        ui.desktop.tab(original).unwrap().layout
    );
}
#[test]
fn split_resize_float_and_mouse_focus_work_with_existing_content() {
    let mut ui = ui();
    let main = conversation(&ui);
    ui.focus_window(main).unwrap();
    let second = ui.split_focused(Axis::Horizontal).unwrap();
    ui.toggle_float().unwrap();
    let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
    {
        let area = terminal.get_frame().area();
        prepare(&mut ui, area);
        terminal.draw(|f| render(f, &ui))
    }
    .unwrap();
    let placement = ui
        .desktop
        .arrange(ratatui::layout::Rect::new(0, 0, 100, 28))
        .into_iter()
        .find(|p| p.window == second)
        .unwrap();
    ui.click(placement.area.x + 1, placement.area.y + 1)
        .unwrap();
    assert_eq!(ui.desktop.focused(), Some(second));
    ui.toggle_float().unwrap();
    assert!(matches!(
        ui.desktop.active_member(second).unwrap().mode,
        WindowMode::Tiled
    ));
    for (w, h) in [(48, 12), (120, 40)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        {
            let area = terminal.get_frame().area();
            prepare(&mut ui, area);
            terminal.draw(|f| render(f, &ui))
        }
        .unwrap();
    }
}
#[test]
fn editor_viewport_uses_the_same_grapheme_wrapping_as_cursor() {
    let mut editor = Editor::default();
    editor.insert("ab 中文👨‍👩‍👧\nlongword");
    let lines = editor.wrapped_lines(5);
    let (col, row) = editor.position(5);
    assert!(row < lines.len());
    assert!(col < 5);
}
