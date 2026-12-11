//! 目录选择回归：预热正文后核对真实窗口身份、画面与布局保持。
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_session_api::{Agent, Error, Message, Session, Snapshot};
use magumu_tui::framework::*;
use magumu_tui::{BufferKind, Ui, View, key_action, prepare, render};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

fn ui(count: u64) -> Ui {
    let mut snapshot = Snapshot::default();
    for id in 1..=count {
        snapshot.agents.insert(
            id,
            Agent {
                backend: None,
                id,
                name: format!("agent_{id}_end"),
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
                recovery: Default::default(),
                id,
                messages: vec![Message::text(
                    "assistant",
                    format!("HISTORY_AGENT_{id}_BODY"),
                )],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
            },
        );
    }
    Ui::new(snapshot)
}

fn window(ui: &Ui, kind: BufferKind) -> WindowId {
    ui.desktop
        .windows()
        .find(|w| ui.desktop.buffer(w.buffer).unwrap().content.kind == kind)
        .unwrap()
        .id
}

fn assert_input(ui: &Ui, input: WindowId, agent: u64) {
    let buffer = ui.desktop.window(input).unwrap().buffer;
    let content = &ui.desktop.buffer(buffer).unwrap().content;
    assert_eq!(content.kind, BufferKind::Editor);
    assert_eq!(content.agent, Some(agent));
}

fn content_rect(ui: &Ui, id: WindowId, area: Rect) -> Rect {
    let placement = ui
        .desktop
        .arrange(area)
        .into_iter()
        .find(|p| p.window == id)
        .unwrap();
    ui.desktop.window(id).unwrap().content_rect(placement.area)
}

fn frame(ui: &mut Ui, area: Rect) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::with_options(
        TestBackend::new(area.right(), area.bottom()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(area),
        },
    )
    .unwrap();
    prepare(ui, area);
    terminal.draw(|f| render(f, ui)).unwrap().buffer.clone()
}

#[track_caller]
fn assert_history(ui: &mut Ui, target: WindowId, agent: u64, area: Rect) {
    let cells = frame(ui, area);
    let buffer = ui.desktop.window(target).unwrap().buffer;
    let content = &ui.desktop.buffer(buffer).unwrap().content;
    assert_eq!(content.kind, BufferKind::Conversation);
    assert_eq!(content.agent, Some(agent));
    let expected = format!("HISTORY_AGENT_{agent}_BODY");
    assert!(content.text().contains(&expected));
    let rect = content_rect(ui, target, area);
    let text = (rect.y..rect.bottom())
        .map(|y| {
            (rect.x..rect.right())
                .map(|x| cells[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains(&expected), "{text}");
    for other in ui.snapshot.agents.keys().filter(|id| **id != agent) {
        assert!(!text.contains(&format!("HISTORY_AGENT_{other}_BODY")));
    }
}

fn press(ui: &mut Ui, code: KeyCode) {
    key_action(ui, KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
}

#[test]
fn directory_keys_replace_warmed_history_and_preserve_other_windows() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 180, 48);
    let editor = window(&ui, BufferKind::Editor);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    ui.focus_window(target).unwrap();
    let split = ui.split_focused(Axis::Horizontal).unwrap();
    ui.focus_window(editor).unwrap();
    ui.insert_text("保留草稿");
    ui.new_tab().unwrap();
    ui.focus_window(directory).unwrap();
    assert_history(&mut ui, target, 1, area);
    let tab = ui.desktop.active_tab().unwrap();
    let layout = ui.desktop.tab(tab).unwrap().clone();
    let split_before = ui.desktop.window(split).unwrap().clone();
    for (code, agent) in [
        (KeyCode::Down, 2),
        (KeyCode::Up, 1),
        (KeyCode::Down, 2),
        (KeyCode::Up, 1),
    ] {
        press(&mut ui, code);
        assert_history(&mut ui, target, agent, area);
        assert_eq!(ui.desktop.focused(), Some(directory));
        assert_eq!(ui.desktop.active_tab(), Some(tab));
        assert_eq!(ui.desktop.tab(tab), Some(&layout));
        assert_eq!(ui.desktop.window(split), Some(&split_before));
        assert_input(&ui, editor, agent);
        assert_eq!(ui.selected_agent, agent as usize - 1);
    }
}

#[test]
fn directory_click_uses_content_rows_and_wheel_keeps_editor_focus() {
    let mut ui = ui(2);
    let area = Rect::new(3, 2, 160, 42);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    let editor = window(&ui, BufferKind::Editor);
    ui.desktop
        .set_window_options(
            directory,
            WindowOptions {
                border: true,
                title: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_history(&mut ui, target, 1, area);
    let rect = content_rect(&ui, directory, area);
    let cells = frame(&mut ui, area);
    let row = (rect.y..rect.bottom())
        .find(|y| {
            (rect.x..rect.right())
                .map(|x| cells[(x, *y)].symbol())
                .collect::<String>()
                .contains("agent_2_end")
        })
        .unwrap();
    // 点击第二条目的第二行；坐标来自实际内容矩形与条目高度。
    ui.click(rect.x, row + 1).unwrap();
    assert_history(&mut ui, target, 2, area);
    assert_eq!(ui.desktop.focused(), Some(directory));
    ui.focus_window(editor).unwrap();
    let tab = ui.desktop.active_tab().unwrap();
    let layout = ui.desktop.tab(tab).unwrap().clone();
    for (delta, agent) in [(-1, 1), (1, 2), (-1, 1)] {
        ui.scroll_at(rect.x, rect.y, delta);
        assert_history(&mut ui, target, agent, area);
        assert_eq!(ui.desktop.focused(), Some(editor));
        assert_input(&ui, editor, agent);
        assert_eq!(ui.desktop.tab(tab), Some(&layout));
    }
    // 标题与目录空白聚焦目录，保留已选择的会话身份。
    ui.click(rect.x, rect.y - 1).unwrap();
    ui.click(rect.x, rect.bottom() - 1).unwrap();
    assert_eq!(ui.desktop.focused(), Some(directory));
    assert_history(&mut ui, target, 1, area);
}

#[test]
fn directory_click_resolves_scrolled_rows_without_display_text_matching() {
    let mut ui = ui(24);
    let area = Rect::new(0, 0, 160, 30);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    ui.focus_window(directory).unwrap();
    assert_history(&mut ui, target, 1, area);
    ui.navigate_agent(20);
    assert_history(&mut ui, target, 21, area);
    let rect = content_rect(&ui, directory, area);
    let w = ui.desktop.window(directory).unwrap();
    assert!(w.viewport.scroll > 0);
    let cells = frame(&mut ui, area);
    let (y, agent) = (rect.y..rect.bottom())
        .find_map(|y| {
            let line = (rect.x..rect.right())
                .map(|x| cells[(x, y)].symbol())
                .collect::<String>();
            ui.snapshot.agents.iter().find_map(|(id, agent)| {
                line.contains(&agent.name).then_some((y, *id))
            })
        })
        .unwrap();
    ui.click(rect.x, y).unwrap();
    assert_history(&mut ui, target, agent, area);
    assert_eq!(ui.selected_agent, agent as usize - 1);
    assert_eq!(ui.desktop.focused(), Some(directory));
}

#[test]
fn directory_missing_default_reports_failure_without_rebinding_a_split() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    ui.focus_window(target).unwrap();
    let split = ui.split_focused(Axis::Horizontal).unwrap();
    ui.desktop.close_window(target).unwrap();
    ui.focus_window(directory).unwrap();
    frame(&mut ui, area);
    let previous = ui.desktop.window(split).unwrap().clone();
    let rect = content_rect(&ui, directory, area);
    let error =
        key_action(&mut ui, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE))
            .unwrap_err();
    assert!(matches!(error, Error::InvalidTransition(ref message)
        if message.contains("默认业务视图窗口")));
    ui.message.clear();
    ui.scroll_at(rect.x, rect.y, 1);
    assert!(ui.message.contains("默认业务视图窗口"));
    frame(&mut ui, area);
    let error = ui.click(rect.x, rect.y + 2).unwrap_err();
    assert!(matches!(error, Error::InvalidTransition(ref message)
        if message.contains("默认业务视图窗口")));
    assert_eq!(ui.desktop.window(split), Some(&previous));
    assert_eq!(ui.selected_agent, 0);
    assert_eq!(ui.desktop.focused(), Some(directory));
}

#[test]
fn directory_selection_restores_conversation_after_shared_view() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    assert_history(&mut ui, target, 1, area);
    ui.select_view(View::Tasks).unwrap();
    ui.focus_window(directory).unwrap();
    press(&mut ui, KeyCode::Down);
    assert_history(&mut ui, target, 2, area);
    for view in [View::Tasks, View::Inbox, View::Components, View::Agents] {
        ui.select_view(view).unwrap();
        assert_eq!(ui.desktop.focused(), Some(directory));
    }
    assert_history(&mut ui, target, 2, area);
}

#[test]
fn directory_selection_keeps_detached_default_identity_and_layout() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    assert_history(&mut ui, target, 1, area);
    let original_tab = ui.desktop.active_tab().unwrap();
    ui.new_tab().unwrap();
    let tab = ui.desktop.active_tab().unwrap();
    ui.desktop.detach_tab_window(tab, target).unwrap();
    ui.focus_window(directory).unwrap();
    let layout = ui.desktop.tab(tab).unwrap().clone();
    press(&mut ui, KeyCode::Down);
    let buffer = ui.desktop.window(target).unwrap().buffer;
    assert_eq!(ui.desktop.buffer(buffer).unwrap().content.agent, Some(2));
    assert_eq!(ui.desktop.focused(), Some(directory));
    assert_eq!(ui.desktop.active_tab(), Some(tab));
    assert_eq!(ui.desktop.tab(tab), Some(&layout));
    assert!(ui.desktop.member(tab, target).is_none());
    ui.desktop.select_tab(original_tab).unwrap();
    assert_history(&mut ui, target, 2, area);
}

#[test]
fn editor_navigation_rebinds_only_its_own_agent() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let editor = window(&ui, BufferKind::Editor);
    assert_history(&mut ui, target, 1, area);
    ui.focus_window(editor).unwrap();
    let split = ui.split_focused(Axis::Horizontal).unwrap();
    let original = ui.desktop.window(editor).unwrap().buffer;
    ui.navigate_agent(1);
    let buffer = ui.desktop.window(split).unwrap().buffer;
    assert_eq!(ui.desktop.buffer(buffer).unwrap().content.agent, Some(2));
    assert_eq!(ui.desktop.window(editor).unwrap().buffer, original);
    assert_eq!(ui.desktop.focused(), Some(split));
    assert_history(&mut ui, target, 1, area);
}

#[test]
fn directory_navigation_and_visible_input_share_the_selected_agent() {
    let mut ui = ui(4);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    let editor = window(&ui, BufferKind::Editor);
    ui.focus_window(directory).unwrap();
    ui.navigate_agent(2);
    assert_history(&mut ui, target, 3, area);

    // 直接聚焦底部原窗口，输入身份与目录所选Agent3一致。
    ui.focus_window(editor).unwrap();
    assert_input(&ui, editor, 3);
    assert_eq!(ui.selected_agent, 2);
    ui.focus_window(directory).unwrap();
    assert_eq!(ui.selected_agent, 2);
    press(&mut ui, KeyCode::Down);
    assert_history(&mut ui, target, 4, area);
}

#[test]
fn missing_directory_target_preserves_input_binding_on_click() {
    let mut ui = ui(2);
    let area = Rect::new(0, 0, 160, 40);
    let target = window(&ui, BufferKind::Conversation);
    let directory = window(&ui, BufferKind::Agents);
    let editor = window(&ui, BufferKind::Editor);
    ui.desktop.close_window(target).unwrap();
    ui.focus_window(editor).unwrap();
    frame(&mut ui, area);
    let rect = content_rect(&ui, directory, area);
    let previous = ui.desktop.window(editor).unwrap().clone();

    let error = ui.click(rect.x, rect.y + 2).unwrap_err();
    assert!(matches!(error, Error::InvalidTransition(_)));
    assert_eq!(ui.desktop.focused(), Some(directory));
    assert_eq!(ui.desktop.window(editor), Some(&previous));
    assert_eq!(ui.selected_agent, 0);
}
