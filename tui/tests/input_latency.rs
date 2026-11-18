use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::*;
use next_tui::{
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
            let client = start_in_application(
                app.clone(),
                Config::demo(),
                BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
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
            let mut draws=vec![];
            let mut terminal=ratatui::Terminal::new(ratatui::backend::TestBackend::new(120,35)).unwrap();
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
                let start=Instant::now();terminal.draw(|frame|desktop.draw(frame)).unwrap();draws.push(start.elapsed().as_micros());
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
