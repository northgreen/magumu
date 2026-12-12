//! 本地 HTTP 验证摘要 length 终态穿过受管模型后自动恢复。
#[path = "support/managed_http.rs"]
mod managed_http;

use magumu_context::RecoveryStateExt;
use magumu_run_controller::*;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// 读取完整请求，保证观察到实际发送的输出额度。
async fn read_request(socket: &mut TcpStream) -> serde_json::Value {
    let mut bytes = Vec::new();
    let boundary = loop {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
        assert!(bytes.len() < 65536);
        if let Some(index) =
            bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            break index + 4;
        }
    };
    let header = String::from_utf8_lossy(&bytes[..boundary]);
    let length: usize = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse().unwrap())
        })
        .unwrap();
    while bytes.len() < boundary + length {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap()
}

async fn serve(listener: TcpListener) -> Vec<serde_json::Value> {
    let mut requests = Vec::new();
    for (limit, reason, text) in [
        (4096, "length", "discarded-partial"),
        (8192, "length", "discarded-partial"),
        (16384, "stop", "complete-summary"),
    ] {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_request(&mut socket).await;
        assert_eq!(request["max_tokens"], limit);
        requests.push(request);
        let body = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices": [{"delta": {"content": text}}]}),
            serde_json::json!({"choices": [{
                "delta": {}, "finish_reason": reason,
            }]}),
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    }
    requests
}

#[tokio::test]
async fn length_recovery_increases_real_http_output_and_publishes_summary() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), scenario())
                .await
                .expect("摘要输出恢复应在本地完成");
        })
        .await;
}

async fn scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
    let server = tokio::task::spawn_local(serve(listener));
    let app = Application::new();
    app.start().await.unwrap();
    let model = Rc::new(
        managed_http::HttpModel::new(&HttpModelSettings {
            name: "local-output-feedback".into(),
            endpoint,
            model: "summary".into(),
            api_key: None,
            api_key_env: None,
            timeouts: ModelTimeouts::default(),
        })
        .unwrap()
        .with_application(app.clone()),
    );
    let mut session = Session {
        id: 448,
        messages: (0..12)
            .map(|ordinal| {
                Message::text("assistant", format!("历史证据 {ordinal}"))
            })
            .collect(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    let original = serde_json::to_value(&session.messages).unwrap();
    let builder = ContextBuilder {
        limit: 131072,
        output_reserve: 16384,
        margin: 512,
    };
    let summary = builder
        .compress(&session, model, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert!(summary.text.contains("complete-summary"));
    assert!(!summary.text.contains("discarded-partial"));
    assert_eq!((summary.start, summary.end), (0, 8));
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .windows(2)
            .all(|pair| { pair[0]["messages"] == pair[1]["messages"] })
    );
    let generation = session.recovery.historian_generation;
    let candidate = Compartment {
        level: 1,
        sources: session.recovery.sources[..8]
            .iter()
            .map(|entry| entry.reference.clone())
            .collect(),
        source_revision: session.context_revision,
        digest: summary.source_digest,
        text: summary.text.clone(),
        generator: summary.generator.clone(),
        budget: 65536,
        generation,
    };
    session
        .recovery
        .publish_compartment(
            &session.messages,
            session.context_revision,
            generation,
            candidate,
        )
        .unwrap();
    assert_eq!(serde_json::to_value(&session.messages).unwrap(), original);
    assert_eq!(session.recovery.compartments.len(), 1);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
