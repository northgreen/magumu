use composition_host::Application;
use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, InputAction},
};
use std::{collections::BTreeMap, rc::Rc};
#[tokio::test]
async fn stream_deltas_preserve_scroll_and_reject_gaps_without_partial_mutation()
 {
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
            let mut state = client.snapshot().await.unwrap();
            let session = state.agents[&agent].session;
            state.sessions.get_mut(&session).unwrap().messages =
                vec![Message::text(
                    "assistant",
                    (0..500)
                        .map(|i| format!("HISTORY_{i:03} 中文 👩‍💻\n"))
                        .collect::<String>(),
                )];
            state.runs.insert(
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
                    text: "stream beginning\n".into(),
                    error: None,
                    steps: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    requests: vec![],
                },
            );
            state.agents.get_mut(&agent).unwrap().current = Some(501);
            let mut sequence = state.sequence;
            desktop
                .dispatch(InputAction::Snapshot(Box::new(state.clone())))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let mut terminal = ratatui::Terminal::new(
                ratatui::backend::TestBackend::new(120, 35),
            )
            .unwrap();
            let view = |terminal: &mut ratatui::Terminal<
                ratatui::backend::TestBackend,
            >| {
                terminal.draw(|f| desktop.draw(f)).unwrap();
                terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
            };
            assert!(view(&mut terminal).contains("stream beginning"));
            for _ in 0..8 {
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
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let now = std::time::Instant::now();
            for frame in 1..40 {
                desktop.advance_scroll(
                    now + std::time::Duration::from_millis(frame * 33),
                );
                desktop
                    .dispatch(InputAction::Prepare {
                        width: 120,
                        height: 35,
                    })
                    .await
                    .unwrap();
            }
            let before = view(&mut terminal);
            assert!(before.contains("HISTORY_"));
            for _ in 0..10 {
                sequence += 1;
                desktop
                    .dispatch(InputAction::TextDeltas(vec![Event {
                        sequence,
                        kind: EventKind::TextDelta {
                            run: 500,
                            text: "new streamed line\n".into(),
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
            }
            let after = view(&mut terminal);
            let conversation = |text: &str| {
                text.split("HISTORY_")
                    .nth(1)
                    .map(|s| s.chars().take(3).collect::<String>())
            };
            assert_eq!(
                conversation(&before),
                conversation(&after),
                "用户回看历史不能随流式追加跳回底部"
            );
            let delta = |sequence, text: &str| Event {
                sequence,
                kind: EventKind::TextDelta {
                    run: 500,
                    text: text.into(),
                },
            };
            assert!(
                desktop
                    .dispatch(InputAction::TextDeltas(vec![
                        delta(sequence + 1, "MUST_NOT_APPLY"),
                        delta(sequence + 3, "gap")
                    ]))
                    .await
                    .is_err()
            );
            assert_eq!(desktop.sequence(), sequence);
            desktop
                .dispatch(InputAction::TextDeltas(vec![
                    delta(sequence, "DUPLICATE_MUST_NOT_APPLY"),
                    delta(sequence + 1, "STREAM_FINAL_MARKER"),
                ]))
                .await
                .unwrap();
            for _ in 0..30 {
                desktop
                    .dispatch(InputAction::Mouse(MouseEvent {
                        kind: MouseEventKind::ScrollDown,
                        column: 50,
                        row: 10,
                        modifiers: KeyModifiers::NONE,
                    }))
                    .await
                    .unwrap();
            }
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let now = std::time::Instant::now();
            for frame in 1..40 {
                desktop.advance_scroll(
                    now + std::time::Duration::from_millis(frame * 33),
                );
            }
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            let text = view(&mut terminal);
            assert!(text.contains("STREAM_FINAL_MARKER"));
            assert!(!text.contains("MUST_NOT_APPLY"));
            // 同sequence的权威快照仍必须使历史缓存失效，不能只依赖消息数量或revision
            state.sequence = sequence + 1;
            state.sessions.get_mut(&session).unwrap().messages[0].content =
                "CHANGED_HISTORY_SAME_REVISION".into();
            state.runs.get_mut(&500).unwrap().text =
                "authoritative snapshot".into();
            state.agents.get_mut(&agent).unwrap().name = "RENAMED_AGENT".into();
            desktop
                .dispatch(InputAction::Snapshot(Box::new(state)))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::TextDeltas(vec![delta(
                    sequence + 2,
                    "append after snapshot",
                )]))
                .await
                .unwrap();
            desktop
                .dispatch(InputAction::Prepare {
                    width: 120,
                    height: 35,
                })
                .await
                .unwrap();
            assert!(
                view(&mut terminal).contains("CHANGED_HISTORY_SAME_REVISION")
            );
            let buffer = terminal.backend().buffer();
            let mut left = String::new();
            for y in 0..35 {
                for x in 0..24 {
                    left.push_str(buffer[(x, y)].symbol());
                }
            }
            assert!(
                left.contains("RENAMED_AGENT"),
                "后续正文增量不能把尚未更新的agent目录缓存误标为最新"
            );
            desktop.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
