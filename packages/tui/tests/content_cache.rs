use composition_compat::{ComponentValue, Effect, Object};
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings, BufferKind,
    components::{DesktopSession, InputAction, content},
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
#[tokio::test]
async fn typing_and_resize_reuse_content_but_snapshot_and_provider_changes_invalidate()
 {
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
            client
                .command(Command::CreateAgent {
                    name: "cache".into(),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let name = content::interface(BufferKind::Conversation);
            let old = app.provider(&name).await.unwrap().unwrap();
            app.retire(old.fiber).await.unwrap();
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            app.provide(
                content::contract(BufferKind::Conversation),
                move |owner, executor| {
                    let count = count.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            content::contract(BufferKind::Conversation),
                            move |_, _, _| {
                                count.set(count.get() + 1);
                                Box::pin(async {
                                    Ok(Effect::read(
                                        Some(magumu_tui::components::Document::text(
                                            "CACHED_PROJECTION",
                                        ))
                                        .into_value()?,
                                    ))
                                })
                            },
                        )
                    })
                },
            )
            .await
            .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 100,
                    height: 30,
                })
                .await
                .unwrap();
            assert_eq!(calls.get(), 1);
            for _ in 0..8 {
                desktop
                    .dispatch(InputAction::Key(KeyEvent::new(
                        KeyCode::Char('a'),
                        KeyModifiers::NONE,
                    )))
                    .await
                    .unwrap();
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 100,
                        height: 30,
                    })
                    .await
                    .unwrap();
            }
            desktop
                .dispatch(InputAction::Prepare {
                    width: 80,
                    height: 24,
                })
                .await
                .unwrap();
            assert_eq!(calls.get(), 1, "输入和resize不能重新请求未改变的内容");
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
            terminal.draw(|frame| desktop.draw(frame)).unwrap();
            let rendered = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(rendered.contains("CACHED_PROJECTION"));
            desktop
                .dispatch(InputAction::Snapshot(Box::new(
                    client.snapshot().await.unwrap(),
                )))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 80,
                    height: 24,
                })
                .await
                .unwrap();
            assert_eq!(calls.get(), 2, "即使业务sequence相同，明确新快照仍必须失效");
            let provider = app.provider(&name).await.unwrap().unwrap();
            app.retire(provider.fiber).await.unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 80,
                    height: 24,
                })
                .await
                .unwrap();
            assert!(
                desktop
                    .inspect()
                    .await
                    .unwrap()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.offline && buffer.text == "CACHED_PROJECTION")
            );
            desktop.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
