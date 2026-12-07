//! 真实协调器确认、流式快照和关闭后的临时视图回归。
use super::*;
use magumu_orchestration::*;
use std::{collections::BTreeMap, rc::Rc, time::Duration};

#[tokio::test]
async fn confirmed_idle_btw_opens_right_and_closed_view_stays_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let app = Application::new();
            let config = AgentSettings::demo();
            let role = config.roles[0].name.clone();
            let client = start_in_application(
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
            assert_eq!(
                desktop.inspect().await.unwrap().windows.len(),
                before.windows.len()
            );
            let run = client.command(reply.command.unwrap()).await.unwrap();
            let snapshot = client.snapshot().await.unwrap();
            let session = snapshot.agents[&agent].session;
            let messages = snapshot.sessions[&session].messages.clone();
            desktop.apply_prepared_snapshot(snapshot).await.unwrap();
            let pane = desktop.inspect().await.unwrap();
            let buffer = pane
                .buffers
                .iter()
                .find(|b| b.title == format!("BTW #{run}"))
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
                assert!(buffer.content.pane.is_none());
            }
            desktop
                .state
                .borrow_mut()
                .close_window(crate::framework::WindowId(window))
                .unwrap();
            desktop.apply_prepared_snapshot(snapshot).await.unwrap();
            assert_eq!(
                desktop.inspect().await.unwrap().windows.len(),
                before.windows.len()
            );
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
