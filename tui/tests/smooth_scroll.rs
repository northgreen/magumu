//! 虚拟单调时钟验证窗口动画、锚点和原宽字边界。
use magumu_orchestration::{Agent, Message, Session, Snapshot};
use magumu_tui::{BufferKind, Ui, framework::Axis, prepare};
use ratatui::layout::Rect;
use std::time::{Duration, Instant};

fn setup() -> Ui {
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
            id: 1,
            recovery: Default::default(),
            messages: vec![Message::text(
                "assistant",
                (0..300)
                    .map(|n| format!("LINE_{n:03} 中文 👩‍💻 长行内容 abcdef\n"))
                    .collect::<String>(),
            )],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
    let mut ui = Ui::new(snapshot);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    let id = ui
        .desktop
        .windows()
        .find(|w| {
            ui.desktop.buffer(w.buffer).unwrap().content.kind
                == BufferKind::Conversation
        })
        .unwrap()
        .id;
    ui.focus_window(id).unwrap();
    ui.scroll_focused(i32::MIN);
    ui
}
fn settle(ui: &mut Ui, start: Instant, area: Rect) {
    for frame in 1..100 {
        ui.advance_scroll(start + Duration::from_millis(frame * 33));
        prepare(ui, area);
    }
}
#[test]
fn accumulating_reversing_and_finishing_uses_target_not_display() {
    let mut ui = setup();
    let now = Instant::now();
    ui.scroll_page(20);
    assert_eq!(ui.viewport().scroll, 0);
    ui.advance_scroll(now + Duration::from_millis(33));
    assert!((1..20).contains(&ui.viewport().scroll));
    ui.scroll_page(20);
    ui.scroll_page(-10);
    settle(&mut ui, now, Rect::new(0, 0, 120, 35));
    assert_eq!(ui.viewport().scroll, 30);
    assert!(!ui.scroll_active());
    assert!(!ui.advance_scroll(now + Duration::from_secs(10)));
}

#[test]
fn wheel_at_top_cancels_pending_tail_follow_without_a_jump() {
    let mut ui = setup();
    let window = ui.desktop.focused().unwrap();
    let placement = ui
        .desktop
        .arrange(Rect::new(0, 0, 120, 35))
        .into_iter()
        .find(|placement| placement.window == window)
        .unwrap();
    let area = ui
        .desktop
        .window(window)
        .unwrap()
        .content_rect(placement.area);
    ui.scroll_page(i32::MAX);
    assert!(ui.viewport().follow);
    assert!(ui.scroll_active());
    ui.scroll_at(area.x, area.y, -3);
    assert!(!ui.viewport().follow);
    assert!(!ui.scroll_active());
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    assert_eq!(ui.viewport().scroll, 0);
}

#[test]
fn streaming_preserves_review_target_and_buffer_replacement_cancels() {
    let mut ui = setup();
    let now = Instant::now();
    ui.scroll_page(40);
    ui.advance_scroll(now + Duration::from_millis(33));
    let mut snapshot = ui.snapshot.clone();
    snapshot.sequence += 1;
    snapshot
        .sessions
        .get_mut(&1)
        .unwrap()
        .messages
        .push(Message::text("assistant", "APPENDED 中文 👩‍💻\n".repeat(100)));
    ui.update(snapshot);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    settle(&mut ui, now, Rect::new(0, 0, 120, 35));
    assert_eq!(ui.viewport().scroll, 40);
    assert!(!ui.viewport().follow);
    ui.scroll_page(20);
    assert!(ui.scroll_active());
    let window = ui.desktop.focused().unwrap();
    let replacement = ui
        .desktop
        .buffers()
        .find(|b| b.content.kind == BufferKind::Runtime)
        .unwrap()
        .id;
    ui.bind_window(window, replacement).unwrap();
    assert!(!ui.scroll_active());
    let before = ui.viewport().scroll;
    assert!(!ui.advance_scroll(now + Duration::from_secs(10)));
    assert_eq!(ui.viewport().scroll, before);
}
#[test]
fn windows_are_independent_and_leaving_finishes_original() {
    let mut ui = setup();
    let original = ui.desktop.focused().unwrap();
    ui.scroll_page(30);
    let second = ui.split_focused(Axis::Vertical).unwrap();
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    ui.focus_window(second).unwrap();
    assert_eq!(ui.desktop.window(original).unwrap().viewport.scroll, 30);
    ui.scroll_focused(0);
    ui.scroll_page(20);
    let before = ui.desktop.window(original).unwrap().viewport.scroll;
    settle(&mut ui, Instant::now(), Rect::new(0, 0, 120, 35));
    assert_eq!(ui.desktop.window(original).unwrap().viewport.scroll, before);
    assert_eq!(ui.viewport().scroll, 20);
}
#[test]
fn resize_maps_display_and_target_to_source_lines() {
    let mut ui = setup();
    let now = Instant::now();
    ui.scroll_page(40);
    ui.advance_scroll(now + Duration::from_millis(33));
    prepare(&mut ui, Rect::new(0, 0, 40, 35));
    settle(&mut ui, now, Rect::new(0, 0, 40, 35));
    let mut expected = setup();
    expected.scroll_focused(40);
    prepare(&mut expected, Rect::new(0, 0, 40, 35));
    assert_eq!(ui.viewport().scroll, expected.viewport().scroll);
}

#[test]
fn following_is_user_intent_before_the_display_reaches_tail() {
    let mut ui = setup();
    ui.scroll_focused(i32::MAX);
    let bottom = ui.viewport().scroll;
    ui.scroll_page(-40);
    assert!(!ui.viewport().follow);
    assert_eq!(ui.viewport().scroll, bottom);
    let now = Instant::now();
    ui.advance_scroll(now + Duration::from_millis(33));
    ui.scroll_page(40);
    assert!(ui.viewport().follow);
    assert!(ui.viewport().scroll < bottom);
    let mut snapshot = ui.snapshot.clone();
    snapshot.sequence += 1;
    snapshot
        .sessions
        .get_mut(&1)
        .unwrap()
        .messages
        .push(Message::text("assistant", "TAIL 中文\n".repeat(50)));
    ui.update(snapshot);
    prepare(&mut ui, Rect::new(0, 0, 120, 35));
    settle(&mut ui, now, Rect::new(0, 0, 120, 35));
    assert!(ui.viewport().follow);
    assert!(
        ui.viewport().scroll > bottom,
        "bottom={bottom}, viewport={:?}, active={}",
        ui.viewport(),
        ui.scroll_active()
    );
    assert!(!ui.scroll_active());
}
#[test]
fn disabled_and_reduced_motion_are_immediate_and_schema_is_strict() {
    for value in [
        serde_json::json!({"scroll":{"enabled":false}}),
        serde_json::json!({"scroll":{"reduced_motion":true}}),
    ] {
        let mut ui = setup();
        ui.scroll_page(20);
        ui.configure_keymap(serde_json::from_value(value).unwrap())
            .unwrap();
        assert_eq!(ui.viewport().scroll, 20);
        assert!(!ui.scroll_active());
        ui.scroll_page(10);
        assert_eq!(ui.viewport().scroll, 30);
        assert!(!ui.advance_scroll(Instant::now()));
    }
    for value in [
        serde_json::json!({"scroll":{"enabled":1}}),
        serde_json::json!({"scroll":{"duration":20}}),
        serde_json::json!({"scroll":{"reduced_motion":null}}),
    ] {
        assert!(
            serde_json::from_value::<magumu_tui::keymap::Config>(value)
                .is_err()
        );
    }
    let schema = magumu_tui::configuration::keymap_schema();
    assert!(schema.to_string().contains("低运动"));
    assert!(schema.to_string().contains("examples"));
}
