//! 只读投影测试通过真实Desktop输入/绘制入口，特意复用供应商call_id以验证原Run身份
use composition_host::Application;
use crossterm::event::{
    KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};
fn execution(agent: Id, run: Id, content: &str) -> ToolExecution {
    ToolExecution {
        tool_session: None,
        tool_generation: 1,
        approval: None,
        id: "shared".into(),
        run,
        agent,
        name: "fs.read".into(),
        arguments: json!({"path":"source.rs"}),
        state: "Completed".into(),
        output: Some(json!({"content":content})),
        error: None,
        progress: String::new(),
        started_ms: 1,
        finished_ms: Some(9),
    }
}
fn messages(run: Id, content: &str) -> [Message; 2] {
    let mut assistant = Message::text("assistant", "");
    assistant.run = Some(run);
    assistant.calls.push(ToolCall {
        id: "shared".into(),
        name: "fs.read".into(),
        arguments: json!({"path":"source.rs"}),
    });
    let mut result = Message::text(
        "tool",
        json!({"ok":true,"result":{"content":content}}).to_string(),
    );
    result.run = Some(run);
    result.call_id = Some("shared".into());
    [assistant, result]
}
async fn prepare(desktop: &DesktopSession) {
    let changes = desktop.subscribe();
    // 展示器每轮有150ms准备预算，冷启动时可能先完成最近一张卡片
    // 与真实UI一样继续处理刷新通知，不把第一轮准备当成最终画面
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let before = *changes.borrow();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 140,
                    height: 55,
                })
                .await
                .unwrap();
            if *changes.borrow() == before {
                break;
            }
        }
    })
    .await
    .expect("卡片准备必须在有界时间内收敛");
}
#[tokio::test]
async fn one_card_per_call_and_click_f5_use_exact_run_not_latest_reused_id() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                app.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "cards".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let mut snapshot = client.snapshot().await.unwrap();
            let session = snapshot.agents[&agent].session;
            snapshot.sessions.get_mut(&session).unwrap().messages =
                std::iter::once(Message::text(
                    "user",
                    "Keep the original data",
                ))
                .chain(messages(100, "fn OLD_RESULT() {}\n"))
                .chain(messages(200, "fn NEW_RESULT() {}\n"))
                .collect();
            snapshot.tools = vec![
                execution(agent, 100, "fn OLD_RESULT() {}\n"),
                execution(agent, 200, "fn NEW_RESULT() {}\n"),
            ];
            let saved =
                serde_json::to_value(&snapshot.sessions[&session].messages)
                    .unwrap();
            assert_eq!(
                serde_json::from_value::<Vec<Message>>(saved).unwrap()[1].run,
                Some(100)
            );
            desktop
                .dispatch(InputAction::Snapshot(Box::new(snapshot)))
                .await
                .unwrap();
            prepare(&desktop).await;
            let content = desktop
                .inspect()
                .await
                .unwrap()
                .buffers
                .into_iter()
                .map(|buffer| buffer.text)
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                content.matches("TOOL fs.read").count(),
                2,
                "each call has exactly one card: {content}"
            );
            assert_eq!(
                content.matches("OLD_RESULT").count(),
                1,
                "原调用结果必须完整展示：{content}"
            );
            assert_eq!(
                content.matches("NEW_RESULT").count(),
                1,
                "新调用结果必须完整展示：{content}"
            );
            assert!(content.contains("行 1–1") && content.contains("8ms"));
            let mut terminal = ratatui::Terminal::new(
                ratatui::backend::TestBackend::new(140, 55),
            )
            .unwrap();
            terminal.draw(|frame| desktop.draw(frame)).unwrap();
            let cells = terminal.backend().buffer();
            let row = (0..55)
                .find(|row| {
                    (0..140)
                        .map(|column| cells[(column, *row)].symbol())
                        .collect::<String>()
                        .contains("OLD_RESULT")
                })
                .unwrap();
            let column = (0..140)
                .find(|column| cells[(*column, row)].symbol() == "O")
                .unwrap();
            desktop
                .dispatch(InputAction::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column,
                    row,
                    modifiers: KeyModifiers::NONE,
                }))
                .await
                .unwrap();
            assert!(
                desktop
                    .inspect()
                    .await
                    .unwrap()
                    .message
                    .contains("Run #100")
            );
            desktop
                .dispatch(InputAction::Key(KeyCode::F(5).into()))
                .await
                .unwrap();
            prepare(&desktop).await;
            let state = desktop.inspect().await.unwrap();
            let buffer = state
                .windows
                .iter()
                .find(|window| Some(window.id) == state.focused)
                .unwrap()
                .buffer;
            let detail = &state
                .buffers
                .iter()
                .find(|item| item.id == buffer)
                .unwrap()
                .text;
            assert!(
                detail.contains("Run #100")
                    && detail.contains("OLD_RESULT")
                    && detail.contains("完整原始记录"),
                "{detail}"
            );
            assert!(
                !detail.contains("NEW_RESULT"),
                "F5 must not redirect to another Run with the same ID"
            );
            desktop
                .dispatch(InputAction::Key(KeyCode::Esc.into()))
                .await
                .unwrap();
            assert!(
                desktop
                    .dispatch(InputAction::Invoke {
                        action: "ui.tool.details".into(),
                        args: json!({"run":999,"call":"shared"})
                    })
                    .await
                    .is_err()
            );
            assert!(
                client.snapshot().await.unwrap().tools.is_empty(),
                "UI projection must not execute or commit a fake tool operation"
            );
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await
}
