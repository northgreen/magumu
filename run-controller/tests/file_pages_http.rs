//! 本地真实HTTP模型根据next续页，逐字重建后使用expected精确补丁。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

async fn request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut block = [0; 8192];
    loop {
        let n = socket.read(&mut block).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&block[..n]);
        assert!(bytes.len() < 2_097_152);
        let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
            continue;
        };
        let length = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|n| n.trim().parse::<usize>().ok())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}
async fn response(socket: &mut tokio::net::TcpStream, output: Value) {
    let event = json!({"type":"response.completed", "response":{
        "status":"completed", "output":[output],
        "usage":{"input_tokens":20,"output_tokens":10}}});
    let body = format!("data: {event}\r\n\r\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}
fn call(id: &str, name: &str, args: Value) -> Value {
    let transport = format!(
        "t_{}",
        name.as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id,
        "name":transport, "arguments":args.to_string(), "status":"completed"})
}
fn tool_result(payload: &Value, id: &str) -> Value {
    let output = &payload["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["type"] == "function_call_output" && item["call_id"] == id
        })
        .unwrap()["output"];
    let envelope: Value =
        serde_json::from_str(output.as_str().unwrap()).unwrap();
    assert_eq!(envelope["ok"], true, "工具必须真实执行成功：{envelope}");
    envelope["result"].clone()
}
async fn server(listener: tokio::net::TcpListener, expected: String) -> usize {
    let (mut socket, _) = listener.accept().await.unwrap();
    let first = request(&mut socket).await;
    assert!(
        first["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "t_66732e72656164")
    );
    response(
        &mut socket,
        call("read0", "fs.read", json!({"path":"file", "max_bytes":64})),
    )
    .await;
    let mut reconstructed = String::new();
    let mut index = 0;
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let payload = request(&mut socket).await;
        let page = tool_result(&payload, &format!("read{index}"));
        reconstructed.push_str(page["text"].as_str().unwrap());
        index += 1;
        assert!(index < 20);
        if page["complete"] == true {
            assert_eq!(reconstructed.as_bytes(), expected.as_bytes());
            response(
                &mut socket,
                call(
                    "patch",
                    "fs.patch",
                    json!({
                "path":"file", "expected":reconstructed, "replacement":"精确续写完成\r\n"}),
                ),
            )
            .await;
            break;
        }
        response(
            &mut socket,
            call(
                &format!("read{index}"),
                "fs.read",
                json!({
            "path":"file", "cursor":page["next"], "max_bytes":64}),
            ),
        )
        .await;
    }
    let (mut socket, _) = listener.accept().await.unwrap();
    let payload = request(&mut socket).await;
    assert_eq!(tool_result(&payload, "patch")["written"], true);
    response(&mut socket, json!({"type":"message", "id":"final", "role":"assistant",
        "status":"completed", "content":[{"type":"output_text", "text":"逐字重建并完成补丁", "annotations":[]}]})).await;
    index
}

#[tokio::test]
async fn real_model_http_continuation_rebuilds_original_before_exact_patch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let original =
                format!("首行\r\n{}\r\n尾部", "  中🙂e\u{301}".repeat(30));
            std::fs::write(root.path().join("file"), &original).unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!(
                "http://{}/v1/responses",
                listener.local_addr().unwrap()
            );
            let server =
                tokio::task::spawn_local(server(listener, original.clone()));
            let app = Application::new();
            app.start().await.unwrap();
            tool_provider::install(&app, root.path()).await;
            let store = AttachmentStore::new(root.path().join("attachments"));
            components::adapter::install_builtin_with_attachments(
                &app,
                store.clone(),
            )
            .await
            .unwrap();
            let provider: ProviderConfig = serde_json::from_value(json!({
            "name":"local", "adapter":"openai-responses", "endpoint":endpoint,
            "models":[{"name":"pages", "model":"pages", "context_length":128000,
                "max_output_tokens":1024}]}))
            .unwrap();
            let models = components::providers::install(
                &app,
                std::slice::from_ref(&provider),
            )
            .await
            .unwrap();
            let mut config = AgentSettings::demo();
            config.providers = vec![provider];
            config.roles[0].confirm_write = false;
            config.roles[0].tools = vec!["fs.read".into(), "fs.patch".into()];
            let tools = Tools::in_application(app.clone());
            let _registrations =
                tools.builtins_with_attachments(store).unwrap();
            let journal_path = root.path().join("history.jsonl");
            let (journal, snapshot) = Journal::open(&journal_path).unwrap();
            let client = start_in_application(
                app.clone(),
                config,
                models,
                tools,
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "分页模型".into(),
                    role: "implementer".into(),
                    model: "local/pages".into(),
                    workspace: root.path().to_path_buf(),
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "定点读取后续写\n精确补丁".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot =
                tokio::time::timeout(Duration::from_secs(20), async {
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if matches!(
                            snapshot.turns[&turn].execution.state,
                            TaskState::Completed | TaskState::Failed
                        ) {
                            break snapshot;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
            assert_eq!(
                snapshot.turns[&turn].execution.state,
                TaskState::Completed,
                "{:?}",
                snapshot.turns[&turn].execution.error
            );
            let pages = server.await.unwrap();
            assert!(pages >= 6, "实际HTTP经过多页续读");
            assert_eq!(
                std::fs::read_to_string(root.path().join("file")).unwrap(),
                "精确续写完成\r\n"
            );
            let session =
                snapshot.sessions[&snapshot.agents[&agent].session].clone();
            let mut pending = std::collections::BTreeSet::new();
            for message in &session.messages {
                for call in &message.calls {
                    assert!(pending.insert(call.id.clone()));
                }
                if let Some(call) = &message.call_id {
                    assert!(pending.remove(call));
                }
            }
            assert!(pending.is_empty(), "所有模型调用均保留配对结果");
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
            drop(client);
            drop(app);
            let (_journal, restored) = Journal::open(&journal_path).unwrap();
            assert_eq!(
                restored.sessions[&session.id].messages,
                session.messages
            );
        })
        .await;
}
