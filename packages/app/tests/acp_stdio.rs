//! 官方SDK独立客户端通过真实子进程stdio访问magumu，无外部模型费用。
use acp::v1::schema::*;
use agent_client_protocol as acp;
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

#[tokio::test]
async fn official_sdk_stdio_permission_text_and_journal() {
    for _ in 0..8 {
        tokio::time::timeout(Duration::from_secs(30), scenario())
            .await
            .unwrap();
    }
}

async fn scenario() {
    let root = tempfile::tempdir().unwrap();
    use base64::Engine;
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    let server_image = encoded.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for index in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let count = stream.read(&mut buffer).await.unwrap();
                assert!(count > 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(end) =
                    request.windows(4).position(|v| v == b"\r\n\r\n")
                {
                    let header = String::from_utf8_lossy(&request[..end]);
                    let size: usize = header
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().unwrap())
                        })
                        .unwrap();
                    if request.len() >= end + 4 + size {
                        let body =
                            std::str::from_utf8(&request[end + 4..]).unwrap();
                        assert!(body.contains(&server_image));
                        assert!(body.contains("image_url"));
                        break;
                    }
                }
            }
            let delta = if index == 0 {
                serde_json::json!({"tool_calls": [{
                    "index": 0, "id": "write", "type": "function",
                    "function": {"name": "fs.patch", "arguments":
                        "{\"path\":\"must-not-exist\",\"expected\":\"\",\"replacement\":\"bad\"}"},
                }]})
            } else {
                serde_json::json!({"content": "STDIO-ACP-PROOF"})
            };
            let body = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                serde_json::json!({"choices": [{"delta": delta}]})
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body,
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let config = root.path().join("config.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&serde_json::json!({
            "roles": [{"name": "implementer", "system_prompt": "isolated test",
                "tools": ["fs.patch"], "write": true}],
            "providers": [{"name": "local", "adapter": "openai-chat-completions",
                "endpoint": format!("http://{address}/generate"),
                "models": [{"name": "demo", "model": "scripted", "context_length": 32768,
                    "input_modalities": ["text", "image"]}]}],
        }))
        .unwrap(),
    )
    .unwrap();
    let journal = root.path().join("journal.jsonl");
    let executable = std::env::var_os("MAGUMU_TEST_BIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_magumu").into());
    let release = acp_release::stage(&executable);
    let executable = release
        .path()
        .join(format!("magumu{}", std::env::consts::EXE_SUFFIX));
    let mut child = tokio::process::Command::new(executable)
        .args(["--acp-stdio", "--log-level", "debug", "--log-dir"])
        .arg(root.path().join("logs"))
        .arg("--config")
        .arg(&config)
        .arg("--workspace")
        .arg(root.path())
        .arg("--journal")
        .arg(&journal)
        .env("HOME", root.path().join("home"))
        .env("XDG_CONFIG_HOME", root.path().join("global"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("MAGUMU_ACP_MODULE", root.path().join("untrusted.so"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let errors = tokio::spawn(async move {
        let mut output = String::new();
        stderr.read_to_string(&mut output).await.unwrap();
        output
    });
    let updates = Arc::new(Mutex::new(Vec::new()));
    let capture = updates.clone();
    let path = root.path().to_path_buf();
    let protocol = acp::Client
        .v1()
        .on_receive_notification(
            async move |update: SessionNotification, _| {
                capture.lock().unwrap().push(update.update);
                Ok(())
            },
            acp::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, reply, _| {
                let deny = request
                    .options
                    .into_iter()
                    .find(|option| {
                        option.kind == PermissionOptionKind::RejectOnce
                    })
                    .unwrap();
                reply.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Selected(
                        SelectedPermissionOutcome::new(deny.option_id),
                    ),
                ))
            },
            acp::on_receive_request!(),
        )
        .connect_with(
            acp::ByteStreams::new(input.compat_write(), output.compat()),
            async move |cx| {
                cx.send_request(InitializeRequest::new(
                    acp::schema::ProtocolVersion::V1,
                ))
                .block_task()
                .await?;
                let session = cx
                    .send_request(NewSessionRequest::new(path))
                    .block_task()
                    .await?
                    .session_id;
                let done = cx
                    .send_request(PromptRequest::new(
                        session,
                        vec![
                            ContentBlock::Text(TextContent::new(
                                "拒绝写入后回答",
                            )),
                            ContentBlock::Image(ImageContent::new(
                                encoded,
                                "image/png",
                            )),
                        ],
                    ))
                    .block_task()
                    .await?;
                assert_eq!(done.stop_reason, StopReason::EndTurn);
                Ok(())
            },
        )
        .await;
    let status = child.wait().await.unwrap();
    let errors = errors.await.unwrap();
    assert!(protocol.is_ok(), "{protocol:?}; stderr={errors}");
    assert!(status.success(), "stderr={errors}");
    assert_acp_assembly(&root.path().join("logs/diagnostic.jsonl"));
    server.await.unwrap();
    assert!(!root.path().join("must-not-exist").exists());
    assert!(updates.lock().unwrap().iter().any(|update| matches!(update,
        SessionUpdate::AgentMessageChunk(chunk) if matches!(&chunk.content,
            ContentBlock::Text(text) if text.text.contains("STDIO-ACP-PROOF")))));
    let (_guard, snapshot) =
        magumu_run_controller::Journal::open(&journal).unwrap();
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.tools.len(), 1);
    assert!(snapshot.sessions.values().any(|session| {
        session
            .messages
            .iter()
            .any(|message| message.content == "STDIO-ACP-PROOF")
    }));
}
fn assert_acp_assembly(path: &std::path::Path) {
    let log = std::fs::read_to_string(path).unwrap();
    let fields = log
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["fields"]
                .clone()
        })
        .collect::<Vec<_>>();
    let entry = |frontend| {
        fields
            .iter()
            .find(|entry| {
                entry["event"] == "app_entry_assembly"
                    && entry["frontend"] == frontend
            })
            .unwrap()
    };
    let id = &entry("shared")["application_id"];
    assert!(id.as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(id, &entry("acp")["application_id"]);
    assert_eq!(id, &entry("acp-retired")["application_id"]);
    let components = |frontend| {
        fields.iter().filter(move |entry| {
            entry["event"] == "app_entry_component"
                && entry["frontend"] == frontend
                && &entry["application_id"] == id
        })
    };
    let identities = fields
        .iter()
        .find(|event| event["event"] == "app_acp_entry")
        .expect("missing ACP entry identities");
    assert_eq!(&identities["application_id"], id);
    for service in ["provider", "coordinator"] {
        let component = &identities[service];
        assert!(component.is_string());
        assert!(
            components("acp").any(|entry| {
                &entry["component"] == component && entry["state"] == "Active"
            }),
            "missing active ACP {service} instance"
        );
        assert!(
            !components("acp-retired")
                .any(|entry| &entry["component"] == component),
            "ACP {service} must retire before application shutdown"
        );
    }
}

#[path = "fixtures/acp_release.rs"]
mod acp_release;
