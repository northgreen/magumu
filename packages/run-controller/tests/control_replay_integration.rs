//! 真实 Responses 请求检验切模型与工具后返回原模型的投影域。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut buffer = [0; 4096];
        let read = socket.read(&mut buffer).await.unwrap();
        assert!(read > 0);
        bytes.extend_from_slice(&buffer[..read]);
        let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&bytes[..end]);
        let length: usize = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            let body = &bytes[end + 4..end + 4 + length];
            return serde_json::from_slice(body).unwrap();
        }
    }
}

fn output(label: &str, tool: bool) -> Vec<Value> {
    let mut items = vec![json!({
        "id": format!("rs_{label}"),
        "type": "reasoning",
        "encrypted_content": format!("opaque_{label}"),
        "summary": [],
    })];
    items.push(if tool {
        json!({
            "id": "fc_probe",
            "type": "function_call",
            "call_id": "call_probe",
            "name": "probe",
            "arguments": "{}",
            "status": "completed",
        })
    } else {
        json!({
            "id": format!("msg_{label}"),
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{
                "type": "output_text",
                "text": format!("body_{label}"),
                "annotations": [],
            }],
        })
    });
    items
}

async fn respond(socket: &mut TcpStream, label: &str, tool: bool) {
    let frame = json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": output(label, tool),
        },
    });
    let body = format!("data: {frame}\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

struct Probe;
impl Tool for Probe {
    fn execute(&self, _: ToolContext, _: Value) -> LocalFuture<Result<Value>> {
        Box::pin(async { Ok(json!({"ok": true})) })
    }
}

fn providers(endpoint: &str, failover: bool) -> Vec<ProviderConfig> {
    ["a", "b"]
        .into_iter()
        .map(|name| {
            serde_json::from_value(json!({
                "name": name,
                "adapter": "openai-responses",
                "endpoint": endpoint,
                "timeouts": {"response_headers_ms": 150},
                "retry": {
                    "max_attempts": 1,
                    "failover": if name == "a" && failover {
                        vec!["b/model"]
                    } else {
                        vec![]
                    },
                },
                "models": [{
                    "name": "model",
                    "model": name,
                    "context_length": 32000,
                    "max_output_tokens": 1024,
                }],
            }))
            .unwrap()
        })
        .collect()
}

async fn run_turn(client: &Client, agent: Id, label: &str) -> Snapshot {
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: format!("{label}\nlocal Responses"),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.agents[&agent].current.is_none() {
                assert_eq!(
                    snapshot.turns[&turn].execution.state,
                    TaskState::Completed,
                    "{:?}",
                    snapshot.turns[&turn].execution.error
                );
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

/// A 的历史密文仅回到 A；B 的工具骨架在返回 A 时依然完整。
#[tokio::test]
async fn responses_switch_filters_foreign_opaque_and_preserves_journal() {
    tokio::task::LocalSet::new()
        .run_until(scenario(false))
        .await;
}

#[tokio::test]
async fn responses_failover_tool_then_primary_restores_only_its_own_domain() {
    tokio::task::LocalSet::new().run_until(scenario(true)).await;
}

async fn scenario(failover: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint = format!("http://{address}/responses");
    let server = tokio::task::spawn_local(serve(listener, failover));
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let mut config = AgentSettings::demo();
    config.providers = providers(&endpoint, failover);
    for role in &mut config.roles {
        role.tools = vec!["probe".into()];
        role.capabilities.clear();
    }
    let models = components::providers::install(&app, &config.providers)
        .await
        .unwrap();
    let tools = Tools::in_application(app.clone());
    let _registration = tools
        .register(
            ToolSpec {
                name: "probe".into(),
                description: "local probe".into(),
                input: json!({"type": "object"}),
                output: json!({"type": "object"}),
                generation: 0,
                permission: Permission::Read,
                parallel: false,
                default_policy: None,
            },
            Probe,
        )
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let journal_path = directory.path().join("journal.jsonl");
    let (journal, recovered) = Journal::open(&journal_path).unwrap();
    let client = start_in_application(
        // Worker、Provider 和工具复用同一受管 Application。
        app.clone(),
        config,
        models,
        tools,
        journal,
        recovered,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "replay".into(),
            role: "reviewer".into(),
            model: "a/model".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let first = run_turn(&client, agent, "first").await;
    let session = first.agents[&agent].session;
    let original = first.sessions[&session]
        .messages
        .iter()
        .find_map(|m| m.replay.clone())
        .unwrap();
    // 原始 A 历史在 B 的计数边缘仍严格拒绝；Worker 负责派生过滤。
    let counted = |model| {
        components::model::client(app.clone(), model).estimate(
            TokenInput::Request {
                messages: first.sessions[&session].messages.clone(),
                tools: vec![],
            },
        )
    };
    assert!(counted("a/model").await.unwrap() > 0);
    assert!(matches!(counted("b/model").await, Err(Error::Protocol(_))));
    assert_eq!(
        first.sessions[&session]
            .recovery
            .materialized
            .as_ref()
            .unwrap()
            .model,
        "a/model"
    );
    if !failover {
        client
            .command(Command::ChangeModel {
                agent,
                model: "b/model".into(),
            })
            .await
            .unwrap();
    }
    let state = run_turn(&client, agent, "second").await;
    assert_eq!(state.agents.len(), 1);
    assert_eq!(
        state.agents[&agent].model,
        if failover { "a/model" } else { "b/model" }
    );
    assert!(
        state.sessions[&session]
            .messages
            .iter()
            .any(|m| m.replay.as_ref() == Some(&original))
    );
    let replays = state.sessions[&session]
        .messages
        .iter()
        .filter_map(|message| message.replay.clone())
        .collect::<Vec<_>>();
    assert!(
        replays
            .iter()
            .any(|replay| replay.domain != original.domain)
    );
    let bodies = server.await.unwrap();
    assert_eq!(bodies.len(), if failover { 4 } else { 2 });
    assert_eq!(bodies[0]["model"], "a");
    if failover {
        let run = state.runs.values().last().unwrap();
        assert_eq!(
            run.requests
                .iter()
                .map(|r| r.model.as_str())
                .collect::<Vec<_>>(),
            ["a/model", "b/model", "a/model"]
        );
        assert_eq!(run.requests[1].parent_request, Some(0));
        assert!(model_selection::failover::eligible(
            run.requests[0].failure.as_ref().unwrap()
        ));
    }
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    let (_journal, recovered) = Journal::open(&journal_path).unwrap();
    assert!(
        recovered.sessions[&session]
            .messages
            .iter()
            .any(|m| m.replay.as_ref() == Some(&original))
    );
    for replay in &replays {
        assert!(
            recovered.sessions[&session]
                .messages
                .iter()
                .any(|message| message.replay.as_ref() == Some(replay))
        );
    }
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn serve(listener: TcpListener, failover: bool) -> Vec<Value> {
    let count = if failover { 4 } else { 2 };
    let mut bodies = Vec::new();
    let mut stalled = Vec::new();
    for index in 0..count {
        let (mut socket, _) = listener.accept().await.unwrap();
        let body = request(&mut socket).await;
        let encoded = body["input"].to_string();
        match index {
            0 => respond(&mut socket, "a", false).await,
            1 if failover => {
                assert!(encoded.contains("opaque_a"));
                stalled.push(socket);
            }
            1 | 2 => {
                assert_eq!(body["model"], "b");
                assert!(!encoded.contains("opaque_a"));
                assert!(encoded.contains("body_a"));
                respond(&mut socket, "b", failover).await;
            }
            3 => {
                assert_eq!(body["model"], "a");
                assert!(encoded.contains("opaque_a"));
                assert!(!encoded.contains("opaque_b"));
                let input = body["input"].as_array().unwrap();
                assert_eq!(
                    input
                        .iter()
                        .filter(|item| item["type"] == "function_call"
                            && item["call_id"] == "call_probe")
                        .count(),
                    1
                );
                assert_eq!(
                    input
                        .iter()
                        .filter(|item| item["type"] == "function_call_output"
                            && item["call_id"] == "call_probe")
                        .count(),
                    1
                );
                respond(&mut socket, "final", false).await;
            }
            _ => unreachable!(),
        }
        bodies.push(body);
    }
    bodies
}
