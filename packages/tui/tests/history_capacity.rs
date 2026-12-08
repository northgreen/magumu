//! 本地真实组件调用验证：超长历史、跨范围滚动、双窗口和容量故障恢复
use composition_host::Application;
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc};

async fn prepare(desktop: &DesktopSession) {
    desktop
        .dispatch(InputAction::Prepare {
            width: 120,
            height: 35,
        })
        .await
        .unwrap();
}
async fn key(desktop: &DesktopSession, code: KeyCode, modifiers: KeyModifiers) {
    desktop
        .dispatch(InputAction::Key(KeyEvent::new(code, modifiers)))
        .await
        .unwrap();
}
fn screen(desktop: &DesktopSession) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 35))
            .unwrap();
    terminal.draw(|frame| desktop.draw(frame)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}
#[tokio::test]
async fn long_history_is_continuous_and_provider_recovers_from_oversized_line()
{
    tokio::task::LocalSet::new()
        .run_until(verify_history())
        .await;
}

async fn verify_history() {
    // 准备真实组件及超过原容量阈值的完整历史
    let app = Application::new();
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "history".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: dir.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    let mut state = client.snapshot().await.unwrap();
    let session = state.agents[&agent].session;
    let source = (0..50_000)
        .map(|index| format!("HISTORY_{index:05} 中文连续原始历史\n"))
        .collect::<String>();
    state.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text("assistant", source.clone())];
    desktop
        .dispatch(InputAction::Snapshot(Box::new(state.clone())))
        .await
        .unwrap();
    // 250ms投影预算可在繁忙时取消一次准备；沿原恢复路径等完整正文发布。
    let mut last_observation = String::new();
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                prepare(&desktop).await;
                let inspect = desktop.inspect().await.unwrap();
                last_observation = format!(
                    "message={:?}，buffers={:?}",
                    inspect.message,
                    inspect
                        .buffers
                        .iter()
                        .map(|buffer| {
                            (&buffer.title, buffer.text.len(), buffer.offline)
                        })
                        .collect::<Vec<_>>()
                );
                if inspect.buffers.iter().any(|buffer| {
                    !buffer.offline && buffer.text.contains("HISTORY_49999")
                }) {
                    break inspect;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
    let inspect = result.unwrap_or_else(|error| {
        panic!("长历史恢复失败：{error}，{last_observation}")
    });
    let conversation = inspect
        .buffers
        .iter()
        .find(|buffer| buffer.text.contains("HISTORY_49999"))
        .unwrap_or_else(|| {
            panic!(
                "完整历史未发布：message={:?}，buffers={:?}",
                inspect.message,
                inspect
                    .buffers
                    .iter()
                    .map(|buffer| {
                        (&buffer.title, buffer.text.len(), buffer.offline)
                    })
                    .collect::<Vec<_>>()
            )
        });
    assert!(!conversation.offline, "{}", inspect.message);
    assert!(conversation.text.contains("HISTORY_00000"));
    // 全文读取/搜索不受内部范围边界影响，也没有可见分页插入的空行
    assert!(conversation.text.contains(
        "HISTORY_01023 中文连续原始历史\nHISTORY_01024 中文连续原始历史"
    ));
    assert!(screen(&desktop).contains("HISTORY_49999"));
    let buffer = conversation.id;

    // 焦点转到正文，分割为共享同一个Buffer的两个Window
    key(&desktop, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    key(&desktop, KeyCode::Char('w'), KeyModifiers::NONE).await;
    // 从默认输入循环寻找正文焦点，避免依赖内部Window编号
    for _ in 0..8 {
        let view = desktop.inspect().await.unwrap();
        if view.windows.iter().any(|window| {
            Some(window.id) == view.focused && window.buffer == buffer
        }) {
            break;
        }
        key(&desktop, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
        key(&desktop, KeyCode::Char('w'), KeyModifiers::NONE).await;
    }
    key(&desktop, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    key(&desktop, KeyCode::Char('v'), KeyModifiers::NONE).await;
    prepare(&desktop).await;
    assert_eq!(
        desktop
            .inspect()
            .await
            .unwrap()
            .windows
            .iter()
            .filter(|window| window.buffer == buffer)
            .count(),
        2
    );
    // 一次翻越多个1024源行范围，窗口仍沿连续坐标移动
    for _ in 0..360 {
        desktop
            .dispatch(InputAction::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 50,
                row: 10,
                modifiers: KeyModifiers::NONE,
            }))
            .await
            .unwrap();
    }
    prepare(&desktop).await;
    let now = std::time::Instant::now();
    for frame in 1..100 {
        desktop
            .advance_scroll(now + std::time::Duration::from_millis(frame * 33));
    }
    prepare(&desktop).await;
    let before = desktop.inspect().await.unwrap();
    let views = before
        .windows
        .iter()
        .filter(|window| window.buffer == buffer)
        .collect::<Vec<_>>();
    assert_ne!(views[0].scroll, views[1].scroll);
    let anchored = screen(&desktop);
    assert!(anchored.contains("HISTORY_"));

    // 在底部追加内容不能移动正在回看的那个Window
    state
        .sessions
        .get_mut(&session)
        .unwrap()
        .messages
        .push(Message::text("assistant", "AFTER_RANGE_END"));
    desktop
        .dispatch(InputAction::Snapshot(Box::new(state.clone())))
        .await
        .unwrap();
    prepare(&desktop).await;
    let after = desktop.inspect().await.unwrap();
    for old in views.iter().filter(|window| !window.follow) {
        let new = after
            .windows
            .iter()
            .find(|window| window.id == old.id)
            .unwrap();
        assert_eq!(new.scroll, old.scroll);
    }
    assert!(screen(&desktop).contains("AFTER_RANGE_END"));

    // 不可分单行导致明确错误，但不击穿core提供者生命周期
    state.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text("user", "x".repeat(8_388_608))];
    desktop
        .dispatch(InputAction::Snapshot(Box::new(state.clone())))
        .await
        .unwrap();
    prepare(&desktop).await;
    assert!(
        desktop
            .inspect()
            .await
            .unwrap()
            .buffers
            .iter()
            .any(|entry| entry.id == buffer && entry.offline)
    );
    state.sessions.get_mut(&session).unwrap().messages =
        vec![Message::text("assistant", "RECOVERED_PROVIDER")];
    desktop
        .dispatch(InputAction::Snapshot(Box::new(state)))
        .await
        .unwrap();
    prepare(&desktop).await;
    let final_state = desktop.inspect().await.unwrap();
    assert!(
        final_state.buffers.iter().any(|entry| {
            entry.id == buffer
                && !entry.offline
                && entry.text.contains("RECOVERED_PROVIDER")
        }),
        "{}",
        final_state.message
    );
    assert!(screen(&desktop).contains("RECOVERED_PROVIDER"));
    eprintln!(
        "long history verified: source_bytes={} lines=50000 shared_windows=2 recovered=true",
        source.len()
    );

    // 回收必须覆盖全部真实端点
    desktop.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
