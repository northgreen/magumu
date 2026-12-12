//! UI 与后台线程通过真实受管路径运行的确定性回归。
use composition_host::Application;
use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
};
use magumu_run_controller::{
    AgentSettings, DemoModel, Journal, Model, StartedSession, Tools,
    start_in_application,
};
use magumu_session_api::{Command, Message};
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

/// 后台线程同步等待闸门时，UI 仍能经 core 编辑、滚动和完成真实绘制。
#[tokio::test(flavor = "current_thread")]
async fn backend_busy_keeps_managed_input_and_drawing_live() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new_interactive().await.unwrap();
            let StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Default::default(),
            )
            .unwrap();
            let root = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "ui-isolation".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let mut snapshot = client.snapshot().await.unwrap();
            let session = snapshot.agents[&agent].session;
            snapshot.sessions.get_mut(&session).unwrap().messages = (0..80)
                .map(|index| {
                    Message::text(
                        "assistant",
                        format!("history line {index}\n").repeat(20),
                    )
                })
                .collect();
            let ui_domain = application.ui_domain().await.unwrap();
            let backend_thread = std::thread::current().id();
            assert_ne!(ui_domain.thread_id(), backend_thread);
            let (ready, mounted) = tokio::sync::oneshot::channel();
            let (start, proceed) = tokio::sync::oneshot::channel();
            let (drawn, frame) = std::sync::mpsc::sync_channel(1);
            let task = tokio::task::spawn_local(async move {
                ui_domain
                    .run(move |application| {
                        Box::pin(async move {
                            let ui = DesktopSession::mount_in_application(
                                application,
                                Bindings::default(),
                                snapshot,
                            )
                            .await
                            .map_err(|error| {
                                composition_compat::Error::Script(
                                    error.to_string(),
                                )
                            })?;
                            ui.dispatch(InputAction::Prepare {
                                width: 120,
                                height: 35,
                            })
                            .await
                            .map_err(|error| {
                                composition_compat::Error::Script(
                                    error.to_string(),
                                )
                            })?;
                            ready.send(()).unwrap();
                            proceed.await.unwrap();
                            let result = exercise(&ui).await;
                            drawn.send(result).unwrap();
                            ui.close().await.map_err(|error| {
                                composition_compat::Error::Script(
                                    error.to_string(),
                                )
                            })
                        })
                    })
                    .await
            });
            mounted.await.unwrap();
            start.send(()).unwrap();
            // 本线程停止泵送 Tokio；成功帧必须由独占 UI 与控制域完成。
            let (visible, thread) = frame
                .recv_timeout(Duration::from_secs(10))
                .expect("后台同步忙碌时，受管 UI 操作应独立完成")
                .unwrap();
            assert!(visible.contains("UI_THREAD_PROBE"));
            assert_ne!(thread, backend_thread);
            task.await.unwrap().unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}

async fn exercise(
    ui: &DesktopSession,
) -> magumu_session_api::Result<(String, std::thread::ThreadId)> {
    for character in "UI_THREAD_PROBE".chars() {
        ui.dispatch(InputAction::Key(KeyEvent::new(
            KeyCode::Char(character),
            KeyModifiers::NONE,
        )))
        .await?;
    }
    ui.dispatch(InputAction::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 60,
        row: 12,
        modifiers: KeyModifiers::NONE,
    }))
    .await?;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 35))
            .unwrap();
    terminal.draw(|frame| ui.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    let text = buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    Ok((text, std::thread::current().id()))
}
