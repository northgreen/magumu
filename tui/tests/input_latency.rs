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
use std::{collections::BTreeMap, rc::Rc, time::Instant};
#[tokio::test]
#[ignore = "显式运行的输入/内容热路径基准；不把机器速度作为功能测试门槛"]
async fn typing_and_prepare_latency() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession { client, runtime: _runtime } = start_in_application(app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "latency".into(),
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
            snapshot.sessions.get_mut(&session).unwrap().messages = (0..100)
                .map(|_| Message::text("assistant", "历史段落 wrapped words 中文\n".repeat(100)))
                .collect();
            desktop
                .dispatch(InputAction::Snapshot(Box::new(snapshot)))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let mut keys = vec![];
            let mut frames = vec![];
            let mut draws = vec![];
            let mut terminal = ratatui::Terminal::new(
                ratatui::backend::TestBackend::new(120, 35),
            ).unwrap();
            for _ in 0..100 {
                let start = Instant::now();
                desktop
                    .dispatch(InputAction::Key(KeyEvent::new(
                        KeyCode::Char('a'),
                        KeyModifiers::NONE,
                    )))
                    .await
                    .unwrap();
                keys.push(start.elapsed().as_micros());
                let start = Instant::now();
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 120,
                        height: 35,
                    })
                    .await
                    .unwrap();
                frames.push(start.elapsed().as_micros());
                let start = Instant::now();
                terminal.draw(|frame| desktop.draw(frame)).unwrap();
                draws.push(start.elapsed().as_micros());
            }
            keys.sort_unstable();
            frames.sort_unstable();
            draws.sort_unstable();
            println!(
                "LATENCY_US key_p50={} key_p95={} prepare_p50={} prepare_p95={} draw_p50={} draw_p95={}",
                keys[50], keys[95], frames[50], frames[95],draws[50],draws[95]
            );
            desktop.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "显式运行流式回复/长历史滚动基准"]
async fn streaming_scroll_latency() {
    let code = std::env::var_os("MAGUMU_TUI_BENCH_CODE").is_some();
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let magumu_run_controller::StartedSession { client, runtime: _runtime } = start_in_application(app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "stream".into(),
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
            snapshot.sessions.get_mut(&session).unwrap().messages = (0..100)
                .map(|_| Message::text("assistant", "历史段落 wrapped words 中文\n".repeat(100)))
                .collect();
            snapshot.runs.insert(
                500,
                Run {
                    id: 500,
                    agent,
                    task: 501,
                    subject: magumu_session_api::ExecutionSubject::Task(501),
                    lease: 1,
                    state: RunState::Generating,
                    prompt: String::new(),
                    tools: vec![],
                    text: if code {
                        format!(
                            "```rust\n{}",
                            "fn example() { let value = 42; println!(\"中文\"); }\n".repeat(800)
                        )
                    } else {
                        "持续输出代码片段 wrapped streaming words 中文\n".repeat(200)
                    },
                    error: None,
                    steps: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    requests: vec![],
                },
            );
            let stop = Rc::new(std::cell::Cell::new(false));
            let finished = stop.clone();
            let responsiveness = tokio::task::spawn_local(async move {
                let mut delays = Vec::new();
                while !finished.get() {
                    let start = Instant::now();
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    delays.push(start.elapsed().as_micros());
                }
                delays
            });
            snapshot.agents.get_mut(&agent).unwrap().current = Some(501);
            desktop
                .dispatch(InputAction::Snapshot(Box::new(snapshot.clone())))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let mut frames = vec![];
            let mut scrolls = vec![];
            for _ in 0..20 {
                snapshot
                    .runs
                    .get_mut(&500)
                    .unwrap()
                    .text
                    .push_str("another streamed segment 中文\n");
                snapshot.sequence += 1;
                let now = Instant::now();
                desktop
                    .dispatch(InputAction::TextDeltas(vec![magumu_session_api::Event {
                        sequence: snapshot.sequence,
                        kind: magumu_session_api::EventKind::TextDelta {
                            run: 500,
                            text: "another streamed segment 中文\n".into(),
                        },
                    }]))
                    .await
                    .unwrap();
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 120,
                        height: 35,
                    })
                    .await
                    .unwrap();
                frames.push(now.elapsed().as_micros());
                let now = Instant::now();
                desktop
                    .dispatch(InputAction::Mouse(crossterm::event::MouseEvent {
                        kind: crossterm::event::MouseEventKind::ScrollUp,
                        column: 50,
                        row: 10,
                        modifiers: KeyModifiers::NONE,
                    }))
                    .await
                    .unwrap();
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 120,
                        height: 35,
                    })
                    .await
                    .unwrap();
                scrolls.push(now.elapsed().as_micros());
            }
            frames.sort_unstable();
            scrolls.sort_unstable();
            println!(
                "STREAM_SCROLL_US update_p50={} update_p95={} scroll_p50={} scroll_p95={}",
                frames[10], frames[19], scrolls[10], scrolls[19]
            );
            stop.set(true);
            let mut delays = responsiveness.await.unwrap();
            delays.sort_unstable();
            println!(
                "UI_THREAD_US heartbeat_p50={} heartbeat_p95={} heartbeat_max={}",
                delays[delays.len() / 2],
                delays[delays.len() * 95 / 100],
                delays.last().unwrap()
            );
            desktop.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
