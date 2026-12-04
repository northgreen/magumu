//! 回环 HTTP 真实 Adapter：组授予文件读取，越权写入有可观察的失败与原文保留。
use magumu_orchestration::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

async fn request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut block = [0; 8192];
        let size = socket.read(&mut block).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&block[..size]);
        assert!(bytes.len() < 2_097_152);
        let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        else {
            continue;
        };
        let length = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|length| length.trim().parse::<usize>().ok())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}
async fn respond(socket: &mut tokio::net::TcpStream, output: Value) {
    let event = json!({
        "type": "response.completed",
        "response": {"status": "completed", "output": [output]},
    });
    let body = format!("data: {event}\r\n\r\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}
fn call(name: &str, id: &str, args: Value) -> Value {
    let transport = name
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    json!({
        "type": "function_call", "id": format!("fc_{id}"), "call_id": id,
        "name": format!("t_{transport}"), "arguments": args.to_string(),
        "status": "completed",
    })
}
fn result(request: &Value, id: &str) -> Value {
    let item = request["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["type"] == "function_call_output" && item["call_id"] == id
        })
        .unwrap();
    serde_json::from_str(item["output"].as_str().unwrap()).unwrap()
}
async fn model(listener: tokio::net::TcpListener) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let payload = request(&mut socket).await;
    assert!(
        payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "t_66732e72656164")
    );
    assert!(
        !payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "t_66732e7061746368")
    );
    respond(
        &mut socket,
        call("fs.read", "read", json!({"path": "file"})),
    )
    .await;
    let (mut socket, _) = listener.accept().await.unwrap();
    let payload = request(&mut socket).await;
    let read = result(&payload, "read");
    assert_eq!(read["ok"], true);
    assert_eq!(read["result"]["text"], "中文能力原文\n");
    // 模型恶意调用未公布的写工具，必须由本地执行边界拒绝。
    respond(
        &mut socket,
        call(
            "fs.patch",
            "write",
            json!({
                "path": "file", "expected": "中文能力原文\n", "replacement": "越权",
            }),
        ),
    )
    .await;
    let (mut socket, _) = listener.accept().await.unwrap();
    let payload = request(&mut socket).await;
    assert_eq!(result(&payload, "write")["ok"], false);
    respond(
        &mut socket,
        json!({
            "type": "message", "id": "final", "role": "assistant",
            "status": "completed", "content": [{
                "type": "output_text", "text": "读取成功，越权写入失败", "annotations": [],
            }],
        }),
    )
    .await;
}
#[tokio::test]
async fn group_read_executes_and_readonly_role_rejects_write_over_real_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                let root = tempfile::tempdir().unwrap();
                std::fs::write(root.path().join("file"), "中文能力原文\n").unwrap();
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}/v1/responses", listener.local_addr().unwrap());
                let server = tokio::task::spawn_local(model(listener));
                let app = Application::new();
                app.start().await.unwrap();
                tool_provider::install(&app, root.path()).await;
                let store =
                    AttachmentStore::new(root.path().join("attachments"));
                components::adapter::install_builtin_with_attachments(
                    &app,
                    store.clone(),
                )
                .await
                .unwrap();
                let provider: ProviderConfig = serde_json::from_value(json!({
                    "name": "local", "adapter": "openai-responses", "endpoint": endpoint,
                    "models": [{"name": "test", "model": "test", "context_length": 128000,
                        "max_output_tokens": 1024}],
                }))
                .unwrap();
                let models = components::providers::install(&app, std::slice::from_ref(&provider))
                    .await
                    .unwrap();
                let mut config = AgentSettings::demo();
                config.providers = vec![provider];
                config.roles[1].tools.clear();
                config.roles[1].capabilities = vec!["builtin.read".into(), "builtin.write".into()];
                let tools = Tools::in_application(app.clone());
                let _registrations =
                    tools.builtins_with_attachments(store).unwrap();
                let path = root.path().join("history");
                let (journal, snapshot) = Journal::open(&path).unwrap();
                let client =
                    start_in_application(app.clone(), config, models, tools, journal, snapshot)
                        .unwrap();
                let agent = client
                    .command(Command::CreateAgent {
                        name: "只读能力".into(),
                        role: "reviewer".into(),
                        model: "local/test".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                let task = client
                    .command(Command::SendMessage {
                        agent,
                        text: "实际读取".into(),
                        blocks: vec![],
                    })
                    .await
                    .unwrap();
                let mut events = client.subscribe();
                let snapshot = loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if matches!(
                        snapshot.turns[&task].execution.state,
                        TaskState::Completed | TaskState::Failed
                    ) {
                        break snapshot;
                    }
                    events.recv().await.unwrap();
                };
                assert_eq!(
                    snapshot.turns[&task].execution.state,
                    TaskState::Completed,
                    "{:?}",
                    snapshot.turns[&task].execution.error
                );
                server.await.unwrap();
                assert_eq!(
                    std::fs::read_to_string(root.path().join("file")).unwrap(),
                    "中文能力原文\n"
                );
                let run = snapshot.runs.values().next().unwrap();
                assert!(run.requests[0].selection.contains("fs.read"));
                assert!(!run.requests[0].selection.contains("fs.patch"));
                assert!(!run.requests[0].selection.tools[0].sources[0].is_empty());
                client.shutdown().await.unwrap();
                app.shutdown().await.unwrap();
                drop(client);
                drop(app);
                let (_, restored) = Journal::open(&path).unwrap();
                assert_eq!(
                    restored.runs[&run.id].requests[0].selection,
                    run.requests[0].selection
                );
            })
            .await
            .unwrap();
        })
        .await;
}
