//! 真实core组件链的参数补全：只改局部文本，不创建任务或执行handler
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc, time::Duration};
#[path = "argument_completion/extensions.rs"]
mod extensions;

async fn setup() -> (Application, Client, DesktopSession, tempfile::TempDir) {
    let app = Application::new();
    app.start().await.unwrap();
    let models = BTreeMap::from([
        ("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>),
        ("unused".into(), Rc::new(DemoModel) as Rc<dyn Model>),
    ]);
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        models,
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    client
        .command(Command::CreateAgent {
            name: "参数测试".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    (app, client, desktop, directory)
}
async fn key(desktop: &DesktopSession, code: KeyCode) {
    desktop
        .dispatch(InputAction::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await
        .unwrap();
}
async fn prepare(desktop: &DesktopSession) {
    desktop
        .dispatch(InputAction::Prepare {
            width: 100,
            height: 35,
        })
        .await
        .unwrap();
}
async fn wait_text(desktop: &DesktopSession, text: &str) {
    for _ in 0..100 {
        let snapshot = desktop.inspect().await.unwrap();
        if snapshot.buffers.iter().any(|buffer| buffer.text == text) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("没有出现预期草稿：{text}");
}
async fn settle(desktop: &DesktopSession) {
    prepare(desktop).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    prepare(desktop).await;
}
async fn close(app: Application, client: Client, desktop: DesktopSession) {
    assert!(client.snapshot().await.unwrap().tasks.is_empty());
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
#[tokio::test]
async fn unused_model_alias_is_a_candidate_but_acceptance_does_not_change_model()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            desktop
                .dispatch(InputAction::Paste("/model un".into()))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Tab).await;
            wait_text(&desktop, "/model unused ").await;
            assert_eq!(
                client
                    .snapshot()
                    .await
                    .unwrap()
                    .agents
                    .values()
                    .next()
                    .unwrap()
                    .model,
                "demo"
            );
            assert!(desktop.take_action_reply().is_none());
            close(app, client, desktop).await;
        })
        .await;
}
#[tokio::test]
async fn parameter_enter_is_normal_submission_until_navigation_activates_a_choice()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            desktop
                .dispatch(InputAction::Paste("/yolo o".into()))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Down).await;
            key(&desktop, KeyCode::Enter).await;
            wait_text(&desktop, "/yolo off ").await;
            assert!(desktop.take_action_reply().is_none());
            key(&desktop, KeyCode::Enter).await;
            let mut reply = None;
            for _ in 0..100 {
                reply = desktop.take_action_reply();
                if reply.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(matches!(
                reply.unwrap().command,
                Some(Command::SetYolo { enabled: false, .. })
            ));
            desktop
                .dispatch(InputAction::Paste("/yolo on".into()))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Enter).await;
            for _ in 0..100 {
                if let Some(reply) = desktop.take_action_reply() {
                    assert!(matches!(
                        reply.command,
                        Some(Command::SetYolo { enabled: true, .. })
                    ));
                    close(app, client, desktop).await;
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("默认没有选中项时Enter必须提交");
        })
        .await;
}
#[tokio::test]
async fn unicode_unclosed_path_has_multiple_results_and_replaces_only_the_current_token()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, directory) = setup().await;
            for name in ["中文 😀 one.json", "中文 😀 two.json"] {
                std::fs::write(directory.path().join(name), "{}").unwrap();
            }
            let prefix =
                format!("/role \"{}/中文 😀 ", directory.path().display());
            desktop.dispatch(InputAction::Paste(prefix)).await.unwrap();
            settle(&desktop).await;
            // Down activates the first sorted result; a second Down selects the other one.
            key(&desktop, KeyCode::Down).await;
            key(&desktop, KeyCode::Down).await;
            key(&desktop, KeyCode::Tab).await;
            let expected = format!(
                "/role \"{}/中文 😀 two.json\" ",
                directory.path().display()
            );
            wait_text(&desktop, &expected).await;
            assert!(desktop.take_action_reply().is_none());
            close(app, client, desktop).await;
        })
        .await;
}
#[tokio::test]
async fn ordinary_attachment_uses_the_same_local_range_and_keeps_suffix() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, directory) = setup().await;
            std::fs::write(
                directory.path().join("中文 文件.txt"),
                "not read by completion",
            )
            .unwrap();
            desktop
                .dispatch(InputAction::Paste("查看 @中文 后续".into()))
                .await
                .unwrap();
            for _ in 0..3 {
                key(&desktop, KeyCode::Left).await;
            }
            settle(&desktop).await;
            key(&desktop, KeyCode::Tab).await;
            wait_text(&desktop, "查看 \"@中文 文件.txt\" 后续").await;
            close(app, client, desktop).await;
        })
        .await;
}

#[tokio::test]
async fn a_task_after_the_first_page_is_found_before_the_candidate_limit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (app, client, desktop, _dir) = setup().await;
            let mut last = 0;
            for index in 0..125 {
                last = client
                    .command(Command::CreateTask {
                        title: format!("未分配任务{index}"),
                        acceptance: "补全不分配任务".into(),
                        parent: None,
                        dependencies: vec![],
                    })
                    .await
                    .unwrap();
            }
            desktop
                .dispatch(InputAction::Snapshot(Box::new(
                    client.snapshot().await.unwrap(),
                )))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Paste(format!("/assign {last}")))
                .await
                .unwrap();
            settle(&desktop).await;
            key(&desktop, KeyCode::Tab).await;
            wait_text(&desktop, &format!("/assign {last} ")).await;
            assert!(client.snapshot().await.unwrap().runs.is_empty());
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
