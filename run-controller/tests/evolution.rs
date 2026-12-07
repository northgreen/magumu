use magumu_run_controller::*;
#[path = "../../test-support/language.rs"]
mod language;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
#[tokio::test]
async fn approved_lua_tool_is_available_at_next_request_boundary() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let definition: LuaToolDefinition = serde_json::from_str(
                include_str!("../../app/tools/greet.json"),
            )
            .unwrap();
            let model = ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "load".into(),
                        name: "component.load".into(),
                        arguments: serde_json::to_value(definition).unwrap(),
                    }),
                    ModelEvent::Finished,
                ]),
                Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "greet".into(),
                        name: "lua.greet".into(),
                        arguments: json!({"name":"agent"}),
                    }),
                    ModelEvent::Finished,
                ]),
                Ok(vec![
                    ModelEvent::Text("greeting verified".into()),
                    ModelEvent::Finished,
                ]),
            ])));
            let mut config = AgentSettings::demo();
            config.roles[0].tools.push("lua.greet".into());
            let app = Application::new();
            // 先创建应用根作用域，再安装工具提供者。
            app.start().await.unwrap();
            let _attachments = tool_provider::temporary(&app).await;
            language::install(&app).await;
            let client = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model) as Rc<dyn Model>,
                )]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let root = tempfile::tempdir().unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "builder".into(),
                    role: "implementer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent: a,
                    text: "load and use tool".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let mut events = client.subscribe();
            let outcome = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let s = client.snapshot().await.unwrap();
                    if let Some(i) = s
                        .interactions
                        .values()
                        .find(|i| i.answer.is_none() && !i.expired)
                    {
                        client
                            .command(Command::Answer {
                                interaction: i.id,
                                answer: "allow".into(),
                            })
                            .await
                            .unwrap();
                    }
                    if s.turns[&turn].execution.state == TaskState::Completed {
                        let r = s.runs.values().next().unwrap();
                        assert!(
                            !r.requests[0]
                                .tools
                                .iter()
                                .any(|s| s.name == "lua.greet")
                        );
                        assert!(
                            r.requests[1]
                                .tools
                                .iter()
                                .any(|s| s.name == "lua.greet"),
                            "{:?}",
                            s.tools
                        );
                        assert_eq!(
                            s.tools
                                .iter()
                                .find(|tool| tool.name == "lua.greet")
                                .unwrap()
                                .output
                                .as_ref()
                                .unwrap()["greeting"],
                            "hello agent from Lua"
                        );
                        break;
                    }
                    let _ = events.recv().await;
                }
            })
            .await;
            // 原预算到期后记录业务末态，保留原有超时断言。
            if outcome.is_err() {
                eprintln!("timeout snapshot: {:#?}", client.snapshot().await);
            }
            outcome.unwrap();
            client
                .command(Command::UnloadTool {
                    name: "lua.greet".into(),
                })
                .await
                .unwrap();
            assert!(
                client
                    .snapshot()
                    .await
                    .unwrap()
                    .catalog
                    .iter()
                    .all(|s| s.name != "lua.greet")
            );
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
