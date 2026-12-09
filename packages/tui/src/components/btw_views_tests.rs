//! 真实协调器确认、流式快照和关闭后的临时视图回归。
use super::*;
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use std::{collections::BTreeMap, rc::Rc, time::Duration};

#[tokio::test]
async fn confirmed_idle_btw_opens_right_and_closed_view_stays_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let app = Application::new();
            let config = magumu_run_controller::AgentSettings::demo();
            let role = config.roles[0].name.clone();
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "btw-pane-reproduction".into(),
                    role,
                    model: "demo".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            let desktop =
                DesktopSession::mount(&client, crate::Bindings::default())
                    .await
                    .unwrap();
            let before = desktop.inspect().await.unwrap();
            let reply = desktop
                .dispatch(InputAction::Invoke {
                    action: "edit.submit".into(),
                    args: serde_json::Value::Null,
                })
                .await;
            assert!(reply.is_ok());
            // 裸命令只开面板，保留主会话及原焦点。
            let blank = || Command::StartBtw {
                agent,
                text: String::new(),
            };
            for _ in 0..2 {
                desktop.state.borrow_mut().pending_actions.push_back(
                    InputReply {
                        command: Some(blank()),
                        auto_assign: None,
                        quitting: false,
                    },
                );
                assert!(desktop.take_action_reply().unwrap().command.is_none());
                let opened = desktop.inspect().await.unwrap();
                assert_eq!(opened.windows.len(), before.windows.len() + 1);
                assert_eq!(opened.focused, before.focused);
                assert!(client.snapshot().await.unwrap().runs.is_empty());
            }
            // 异步命令与直接输入共用真实待提交回执入口。
            let command = Command::StartBtw {
                agent,
                text: "Explain this session".into(),
            };
            desktop
                .state
                .borrow_mut()
                .pending_actions
                .push_back(InputReply {
                    command: Some(command),
                    auto_assign: None,
                    quitting: false,
                });
            let reply = desktop.take_action_reply().unwrap();
            let submission = desktop
                .take_btw_submission(reply.command.as_ref().unwrap())
                .unwrap();
            assert_eq!(
                desktop.inspect().await.unwrap().windows.len(),
                before.windows.len() + 1
            );
            let run = client.command(reply.command.unwrap()).await.unwrap();
            assert!(desktop.confirm_btw_submission(submission, run).is_none());
            let snapshot = client.snapshot().await.unwrap();
            let branch_session = snapshot.subagents[&run].agent.session;
            let session = snapshot.agents[&agent].session;
            let messages = snapshot.sessions[&session].messages.clone();
            desktop.apply_prepared_snapshot(snapshot).await.unwrap();
            let pane = desktop.inspect().await.unwrap();
            let buffer = pane
                .buffers
                .iter()
                .find(|b| b.title == format!("BTW #{branch_session}"))
                .unwrap();
            let window = pane
                .windows
                .iter()
                .find(|w| w.buffer == buffer.id)
                .unwrap()
                .id;
            assert_eq!(pane.windows.len(), before.windows.len() + 1);
            assert_eq!(pane.focused, before.focused);
            let mut snapshot = client.snapshot().await.unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while !snapshot.subagents[&run].drained {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    snapshot = client.snapshot().await.unwrap();
                }
            })
            .await
            .unwrap();
            assert_eq!(
                serde_json::to_value(&snapshot.sessions[&session].messages)
                    .unwrap(),
                serde_json::to_value(messages).unwrap()
            );
            desktop
                .apply_prepared_snapshot(snapshot.clone())
                .await
                .unwrap();
            {
                let state = desktop.state.borrow();
                let buffer = state
                    .desktop
                    .buffer(crate::framework::BufferId(buffer.id))
                    .unwrap();
                assert!(
                    buffer.content.text().contains(&snapshot.runs[&run].text)
                );
                assert!(buffer.content.text().contains("Explain this session"));
                assert!(!snapshot.runs[&run].text.is_empty());
                assert_eq!(
                    buffer
                        .content
                        .text()
                        .matches(snapshot.runs[&run].text.as_str())
                        .count(),
                    1
                );
                assert!(buffer.content.pane.is_none());
            }
            {
                let mut state = desktop.state.borrow_mut();
                state.snapshot.agents.get_mut(&agent).unwrap().session += 1000;
                assert!(super::super::btw_views::escape(&state).is_none());
                state.snapshot.agents.get_mut(&agent).unwrap().session =
                    session;
            }
            let repeated = client
                .command(Command::StartBtw {
                    agent,
                    text: "A follow-up in the same branch".into(),
                })
                .await
                .unwrap();
            assert_eq!(
                client.snapshot().await.unwrap().subagents[&repeated]
                    .agent
                    .session,
                branch_session
            );
            desktop
                .apply_prepared_snapshot(client.snapshot().await.unwrap())
                .await
                .unwrap();
            let repeated_pane = desktop.inspect().await.unwrap();
            assert_eq!(repeated_pane.windows.len(), pane.windows.len());
            assert!(
                repeated_pane
                    .windows
                    .iter()
                    .any(|w| { w.id == window && w.buffer == buffer.id })
            );
            // 最后展示关闭即释放支线；裸命令打开新的空面板。
            desktop
                .state
                .borrow_mut()
                .desktop
                .close_window(crate::framework::WindowId(window))
                .unwrap();
            desktop.reap_btw().unwrap();
            let close = desktop.take_action_reply().unwrap().command.unwrap();
            assert!(matches!(close, Command::CloseBtw { run: id }
                if id == repeated));
            client.command(close).await.unwrap();
            desktop
                .apply_prepared_snapshot(snapshot.clone())
                .await
                .unwrap();
            assert!(
                desktop
                    .state
                    .borrow()
                    .desktop
                    .buffer(crate::framework::BufferId(buffer.id))
                    .is_none()
            );
            desktop
                .state
                .borrow_mut()
                .pending_actions
                .push_back(InputReply {
                    command: Some(blank()),
                    auto_assign: None,
                    quitting: false,
                });
            assert!(desktop.take_action_reply().unwrap().command.is_none());
            let reopened = desktop.inspect().await.unwrap();
            assert_eq!(reopened.windows.len(), pane.windows.len());
            assert!(
                reopened
                    .buffers
                    .iter()
                    .all(|b| b.title != format!("BTW #{branch_session}"))
            );
            let new_buffer = desktop
                .state
                .borrow()
                .desktop
                .buffers()
                .find(|b| b.title.starts_with("BTW #"))
                .map(|b| b.id)
                .unwrap();
            assert!(
                !desktop
                    .state
                    .borrow()
                    .desktop
                    .buffer(new_buffer)
                    .unwrap()
                    .content
                    .text()
                    .contains("Explain this session")
            );
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    let released = !snapshot.subagents.contains_key(&repeated);
                    desktop.apply_prepared_snapshot(snapshot).await.unwrap();
                    if released {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                desktop.inspect().await.unwrap().windows.len(),
                before.windows.len() + 1
            );
            assert!(
                desktop
                    .state
                    .borrow()
                    .desktop
                    .buffer(crate::framework::BufferId(buffer.id))
                    .is_none()
            );
            assert!(
                !client
                    .snapshot()
                    .await
                    .unwrap()
                    .sessions
                    .contains_key(&branch_session)
            );
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

proptest::proptest! {
    #[test]
    fn optional_btw_question_accepts_unicode_raw_tail(
        question in "[^\\p{Cc}]{0,120}",
    ) {
        let syntax = crate::commands::builtin_syntax("/btw").unwrap();
        proptest::prop_assert!(syntax.parse("/btw").is_ok());
        let input = format!("/btw {question}");
        proptest::prop_assert!(syntax.parse(&input).is_ok());
    }
}
