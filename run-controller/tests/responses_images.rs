//! 本地真实HTTP：用户图→并行工具→read图片→opaque重放→续写与恢复
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(4, 3, image::Rgba([1, 2, 3, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}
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
fn message(text: &str) -> Value {
    json!({
        "type": "message", "id": "msg_1", "role": "assistant",
        "status": "completed", "content": [
            {"type": "output_text", "text": text, "annotations": []}
        ]
    })
}
fn completed(output: Vec<Value>) -> Value {
    json!({
        "type": "response.completed", "response": {
            "status": "completed", "output": output,
            "usage": {"input_tokens": 40, "output_tokens": 12,
                "input_tokens_details": {"cached_tokens": 20},
                "output_tokens_details": {"reasoning_tokens": 5}}
        }
    })
}
async fn respond(socket: &mut tokio::net::TcpStream, event: Value) {
    let body = format!("data: {event}\r\n\r\n");
    let header = format!(
        concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n",
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
        ),
        body.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    // 故意把中文与SSE分隔符拆到不同HTTP写入
    for byte in body.bytes() {
        socket.write_all(&[byte]).await.unwrap();
    }
}
fn assert_image(part: &Value, bytes: &[u8]) {
    use base64::Engine;
    assert_eq!(part["type"], "input_image");
    let encoded = part["image_url"]
        .as_str()
        .unwrap()
        .strip_prefix("data:image/png;base64,")
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap(),
        bytes
    );
}
async fn server(listener: tokio::net::TcpListener, bytes: Vec<u8>) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let first = request(&mut socket).await;
    assert_eq!(first["store"], false);
    assert_eq!(first["model"], "remote-vision");
    assert_eq!(first["max_output_tokens"], 1024);
    assert_eq!(first["reasoning"]["effort"], "low");
    assert!(first.get("previous_response_id").is_none());
    let parts = first["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "input_image")
        .collect::<Vec<_>>();
    assert_eq!(parts.len(), 1);
    assert_image(parts[0], &bytes);
    let output = vec![
        message("先读取图片"),
        json!({"type": "reasoning", "id": "rs_1",
            "encrypted_content": "private-state", "summary": [
                {"type": "summary_text", "text": "读取后分析"}]}),
        json!({"type": "function_call", "id": "fc_read", "call_id": "read",
            "name": "t_66732e72656164", "arguments": "{\"path\":\"image.dat\"}",
            "status": "completed"}),
        json!({"type": "function_call", "id": "fc_list", "call_id": "list",
            "name": "t_66732e6c697374", "arguments": "{\"path\":\".\"}",
            "status": "completed"}),
    ];
    respond(&mut socket, completed(output)).await;
    let (mut socket, _) = listener.accept().await.unwrap();
    let second = request(&mut socket).await;
    let input = second["input"].as_array().unwrap();
    assert!(
        input
            .iter()
            .any(|i| i["encrypted_content"] == "private-state")
    );
    let result = input
        .iter()
        .find(|i| i["type"] == "function_call_output" && i["call_id"] == "read")
        .unwrap();
    let image = result["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["type"] == "input_image")
        .unwrap();
    assert_image(image, &bytes);
    assert!(
        input
            .iter()
            .any(|i| i["type"] == "function_call_output"
                && i["call_id"] == "list")
    );
    respond(&mut socket, completed(vec![message("图片续写完成")])).await;
}
#[tokio::test]
async fn actual_agent_roundtrip_and_journal_restore_preserve_images_and_reasoning()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}
async fn scenario() {
    scenario_with_config(|_, provider| {
        let mut config = AgentSettings::demo();
        config.providers = vec![provider];
        for role in &mut config.roles {
            role.tools = vec!["fs.read".into(), "fs.list".into()];
        }
        config
    })
    .await;
}

pub(crate) async fn scenario_with_config(
    load: impl FnOnce(&std::path::Path, ProviderConfig) -> AgentSettings,
) {
    // 准备独立工作区、附件和历史；不写用户状态，不请求付费服务
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let bytes = png();
    std::fs::write(root.join("image.dat"), &bytes).unwrap();
    let store = AttachmentStore::new(directory.path().join("attachments"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let server = tokio::task::spawn_local(server(listener, bytes.clone()));
    let app = Application::new();
    app.start().await.unwrap();
    tool_provider::install(&app, directory.path()).await;
    store.attach(&app).unwrap();
    let image = store.import(&bytes, "clipboard".into()).await.unwrap();
    components::adapter::install_builtin_with_attachments(&app, store.clone())
        .await
        .unwrap();
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local", "adapter": "openai-responses", "endpoint": endpoint,
        "models": [{"name": "vision", "model": "remote-vision",
            "context_length": 64000, "max_output_tokens": 1024,
            "input_modalities": ["text", "image"],
            "parameters": {"reasoning": {"effort": "low"}}}]
    }))
    .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let tools = Tools::in_application(app.clone());
    let _registrations =
        tools.builtins_with_attachments(store.clone()).unwrap();
    let config = load(directory.path(), provider);
    let history = directory.path().join("history.jsonl");
    let (journal, snapshot) = Journal::open(&history).unwrap();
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
            name: "视觉验收".into(),
            role: "reviewer".into(),
            model: "local/vision".into(),
            workspace: root,
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "先读工具图片再续写".into(),
            blocks: vec![ContentBlock::Image {
                image: image.clone(),
            }],
        })
        .await
        .unwrap();
    let snapshot = wait(&client, turn).await;
    assert_eq!(snapshot.turns[&turn].execution.state, TaskState::Completed);
    let session = &snapshot.sessions[&snapshot.agents[&agent].session];
    assert!(session.messages.iter().any(|m| {
        m.role == "tool"
            && m.blocks
                .iter()
                .any(|b| matches!(b, ContentBlock::Image { .. }))
    }));
    assert_eq!(session.messages.last().unwrap().content, "图片续写完成");
    let run = snapshot.runs.values().last().unwrap();
    assert_eq!(run.input_tokens, 80);
    assert_eq!(run.output_tokens, 24);
    assert_eq!(run.requests[0].usage.as_ref().unwrap().reasoning, Some(5));
    server.await.unwrap();
    assert_eq!(store.read(&image).await.unwrap(), bytes);
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    drop(client);
    drop(app);
    let (journal, restored) = Journal::open(&history).unwrap();
    assert!(
        restored
            .sessions
            .values()
            .flat_map(|s| &s.messages)
            .any(|m| m
                .replay
                .as_ref()
                .is_some_and(|r| r.summary == ["读取后分析"]))
    );
    assert!(!std::fs::read_to_string(history).unwrap().contains("base64"));
    drop(journal);
}
async fn wait(client: &Client, turn: Id) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            match snapshot.turns[&turn].execution.state {
                TaskState::Completed | TaskState::Failed => return snapshot,
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap()
}
