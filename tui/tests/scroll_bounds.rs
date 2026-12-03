use magumu_orchestration::{Agent, Message, Session, Snapshot};
use magumu_tui::{BufferKind, Ui, prepare, render};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

fn setup() -> (Ui, Terminal<TestBackend>) {
    let mut snapshot = Snapshot::default();
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "scroll".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: ".".into(),
            session: 1,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.sessions.insert(
        1,
        Session {
            recovery: magumu_orchestration::RecoveryState::default(),
            id: 1,
            messages: vec![Message::text(
                "assistant",
                (0..100)
                    .map(|n| format!("LINE_{n:03} wrapped 中文 text\n"))
                    .collect::<String>(),
            )],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    let mut ui = Ui::new(snapshot);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    (ui, Terminal::new(TestBackend::new(120, 35)).unwrap())
}
fn picture(
    terminal: &mut Terminal<TestBackend>,
    ui: &Ui,
) -> ratatui::buffer::Buffer {
    terminal.draw(|frame| render(frame, ui)).unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn repeated_wheel_at_bottom_never_draws_an_overscrolled_intermediate_frame() {
    let (mut ui, mut terminal) = setup();
    let expected = picture(&mut terminal, &ui);
    for _ in 0..30 {
        ui.scroll_at(50, 10, 3);
        assert_eq!(
            picture(&mut terminal, &ui),
            expected,
            "输入后、异步Prepare前不能显示越界画面"
        );
        prepare(&mut ui, Rect::new(0, 0, 120, 35));
        assert_eq!(picture(&mut terminal, &ui), expected);
    }
}

#[test]
fn focused_keyboard_and_mouse_scrolling_clamp_to_same_bounds() {
    let (mut ui, mut terminal) = setup();
    let conversation = ui
        .desktop
        .windows()
        .find(|window| {
            ui.desktop.buffer(window.buffer).unwrap().content.kind
                == BufferKind::Conversation
        })
        .unwrap()
        .id;
    ui.focus_window(conversation).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    ui.scroll_focused(i32::MAX);
    let bottom = picture(&mut terminal, &ui);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    assert_eq!(picture(&mut terminal, &ui), bottom);
    ui.scroll_focused(i32::MIN);
    let top = picture(&mut terminal, &ui);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    assert_eq!(picture(&mut terminal, &ui), top);
    for _ in 0..20 {
        ui.scroll_at(50, 10, -3);
        assert_eq!(picture(&mut terminal, &ui), top);
        prepare(&mut ui, Rect::new(0, 0, 120, 35));
    }
}
