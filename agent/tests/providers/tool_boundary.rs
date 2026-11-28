//! Provider 额外 HTTP 尝试保持同一工具结果；Worker 和工具副作用各执行一次
use super::*;
use serde_json::json;
struct Counter(Rc<Cell<u32>>);
impl Tool for Counter {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let count = self.0.clone();
        Box::pin(async move {
            count.set(count.get() + 1);
            Ok(json!({"count": count.get()}))
        })
    }
}

#[tokio::test]
async fn retrying_the_followup_http_never_reexecutes_the_tool_or_run() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = request(&mut socket).await;
                let tool = &body["tools"][0]["function"]["name"];
                let event = json!({
                    "choices": [{
                        "delta": {"tool_calls": [{
                            "index": 0,
                            "id": "counter",
                            "function": {"name": tool, "arguments": "{}"}
                        }]},
                        "finish_reason": "tool_calls"
                    }]
                });
                let body = format!("data: {event}\n\ndata: [DONE]\n\n");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
                Connection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                drop(socket);
                let mut frozen = None;
                for _ in 0..3 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    let results: Vec<_> = body["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|v| v["role"] == "tool")
                        .collect();
                    assert_eq!(results.len(), 1);
                    assert!(results[0]["content"].as_str().unwrap().contains("count"));
                    if let Some(previous) = &frozen {
                        assert_eq!(previous, &body);
                    }
                    frozen = Some(body);
                    let body = r#"{"error":{"code":"busy"}}"#;
                    let response = format!(
                        "HTTP/1.1 409 Busy\r\nRetry-After: 0\r\n\
                    Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
                assert!(
                    tokio::time::timeout(Duration::from_millis(80), listener.accept())
                        .await
                        .is_err()
                );
            });
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin_with_attachments(
                &app,
                AttachmentStore::new(root.path().join("attachments")),
            )
            .await
            .unwrap();
            let count = Rc::new(Cell::new(0));
            let tools = Tools::in_application(app.clone());
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "test.count".into(),
                        description: "实际副作用计数器".into(),
                        input: json!({"type": "object", "additionalProperties": false}),
                        output: json!({"type": "object"}),
                        generation: 0,
                        permission: Permission::Read,
                        default_policy: None,
                        parallel: true,
                    },
                    Counter(count.clone()),
                )
                .unwrap();
            let mut definition = provider(format!("http://{address}/test"));
            definition.retry.rules = vec![
                serde_json::from_value(json!({
                    "id": "busy", "code": ["busy"], "max_attempts": 3
                }))
                .unwrap(),
            ];
            let models = components::providers::install(&app, std::slice::from_ref(&definition))
                .await
                .unwrap();
            let mut config = Config::demo();
            config.providers = vec![definition];
            for role in &mut config.roles {
                role.tools = vec!["test.count".into()];
            }
            let client = start_in_application(
                app.clone(),
                config,
                models,
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "counter".into(),
                    role: "implementer".into(),
                    model: "primary/fast".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::CreateTask {
                    title: "count once".into(),
                    acceptance: "count once".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task,
                    agent,
                    revision: 0,
                })
                .await
                .unwrap();
            let snapshot = tokio::time::timeout(Duration::from_secs(3), async {
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.tasks[&task].state == TaskState::Failed {
                        break state;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            assert_eq!(
                count.get(),
                1,
                "task error: {:?}",
                snapshot.tasks[&task].error
            );
            assert_eq!(snapshot.tasks[&task].attempts.len(), 1);
            assert_eq!(snapshot.tools.len(), 1);
            assert_eq!(snapshot.tools[0].output.as_ref().unwrap()["count"], 1);
            server.await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
