//! 滚轮只唤醒视口，不查询命令服务，也不吞掉并发到达的正文通知。
use super::super::desktop::InputAction;
use super::Control;
use crate::{Ui, workspace::AppBuffer};
use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::{cell::RefCell, rc::Rc};

#[tokio::test]
async fn wheel_uses_cached_viewport_and_keeps_content_notifications_independent()
 {
    tokio::task::LocalSet::new().run_until(check_wheel()).await;
}

async fn check_wheel() {
    let app = composition_host::Application::new();
    app.start().await.unwrap();
    let root = app.scope_root("wheel.control", vec![]).await.unwrap();
    let mut ui = Ui::new(Default::default());
    let mut content = AppBuffer::extension();
    content.lines = (0..500)
        .map(|line| crate::scene::text::Line::raw(format!("LINE_{line:03}")))
        .collect();
    let buffer = ui.desktop.create_buffer("wheel", content);
    let window = ui.desktop.focused().unwrap();
    ui.bind_window(window, buffer).unwrap();
    crate::prepare(&mut ui, Rect::new(0, 0, 120, 35));
    ui.scroll_focused(i32::MIN);
    let placement = ui
        .desktop
        .arrange(ui.last_area)
        .into_iter()
        .find(|placement| placement.window == window)
        .unwrap();
    let area = ui
        .desktop
        .window(window)
        .unwrap()
        .content_rect(placement.area);
    let viewport = ui.viewport_changes.subscribe();
    let (changes, content_changed) = tokio::sync::watch::channel(0);
    let state = Rc::new(RefCell::new(ui));
    let control = Control {
        application: app.clone(),
        root: root.context(),
        code_owner: root.context().core_owner(),
        state: state.clone(),
        changes,
    };
    let event = InputAction::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: area.x,
        row: area.y,
        modifiers: KeyModifiers::NONE,
    });

    // 没有安装命令/补全服务；滚轮成功也证明没有绕入这些异步查询。
    control.dispatch(event.clone()).await.unwrap().unwrap();
    assert_eq!(state.borrow().viewport().scroll, 3);
    assert!(viewport.has_changed().unwrap());
    assert!(!content_changed.has_changed().unwrap());
    assert!(!state.borrow().scroll_active());

    super::super::desktop::touch(&control.changes);
    control.dispatch(event).await.unwrap().unwrap();
    assert!(content_changed.has_changed().unwrap());
    assert_eq!(state.borrow().viewport().scroll, 6);
    root.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
