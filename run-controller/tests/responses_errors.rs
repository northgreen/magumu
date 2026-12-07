//! Responses错误终态与HTTP取消不能重放或发布半个工具
#[path = "support/managed_http.rs"]
mod managed_http;
use magumu_run_controller::*;
use managed_http::ResponsesModel;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

async fn open() -> (ResponsesModel, tokio::net::TcpListener) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model = ResponsesModel::new(&HttpModelSettings {
        name: "local".into(),
        model: "test".into(),
        api_key_env: None,
        api_key: None,
        endpoint: format!(
            "http://{}/responses",
            listener.local_addr().unwrap()
        ),
        timeouts: Default::default(),
    })
    .unwrap();
    (model, listener)
}
fn request() -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        messages: vec![Message::text("user", "test")],
        tools: vec![],
        cache_key: None,
        output_limit: Some(32),
    }
}
async fn serve(listener: tokio::net::TcpListener, event: Value) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut request = [0; 16384];
    assert!(socket.read(&mut request).await.unwrap() > 0);
    let body = format!("data: {event}\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
async fn collect(event: Value) -> (Result<()>, Vec<ModelEvent>) {
    let (model, listener) = open().await;
    let server = tokio::spawn(serve(listener, event));
    let (tx, mut rx) = mpsc::channel(16);
    let result = model
        .generate(request(), tx, CancellationToken::new())
        .await;
    server.await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    (result, events)
}
#[tokio::test]
async fn failed_error_and_eof_without_terminal_fail_closed() {
    for event in [
        json!({"type": "response.failed", "response": {
            "status": "failed", "error": {"message": "private server detail"}
        }}),
        json!({"type": "error", "message": "private server detail"}),
        json!({"type": "response.created"}),
    ] {
        let (result, events) = collect(event).await;
        assert!(result.is_err());
        assert!(!format!("{result:?}").contains("private server detail"));
        assert!(!events.iter().any(|event| matches!(
            event,
            ModelEvent::Call(_) | ModelEvent::Replay(_)
        )));
    }
}
#[tokio::test]
async fn incomplete_preserves_terminal_only_text_and_usage_without_calls() {
    for (raw, reason) in [
        ("max_output_tokens", StopReason::Length),
        ("content_filter", StopReason::ContentFilter),
        ("unknown", StopReason::Error),
    ] {
        let (result, events) = collect(json!({
            "type": "response.incomplete", "response": {
                "status": "incomplete", "incomplete_details": {"reason": raw},
                "output": [{"type": "message", "content": [
                    {"type": "output_text", "text": "保留部分正文"}
                ]}], "usage": {"input_tokens": 8, "output_tokens": 4}
            }
        }))
        .await;
        assert!(result.is_err());
        assert!(events.iter().any(|e| matches!(e,
            ModelEvent::Text(text) if text == "保留部分正文")));
        assert!(events.iter().any(|e| matches!(e,
            ModelEvent::End(finish) if finish.reason == reason)));
        assert!(!events.iter().any(|e| matches!(e, ModelEvent::Call(_))));
    }
}
#[tokio::test]
async fn cancel_closes_real_stream_and_never_replays() {
    let (model, listener) = open().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 16384];
        let n = socket.read(&mut buffer).await.unwrap();
        assert!(n > 0);
        let wire = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n",
            "Connection: close\r\n\r\n",
            "data: {\"type\":\"response.output_text.delta\",",
            "\"output_index\":0,\"content_index\":0,\"delta\":\"partial\"}\n\n",
        );
        socket.write_all(wire.as_bytes()).await.unwrap();
        let eof = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            socket.read(&mut buffer),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(eof, 0, "取消必须关闭真实连接");
    });
    let (tx, mut rx) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let generation = model.generate(request(), tx, cancel.clone());
    tokio::pin!(generation);
    tokio::select! {
        event = rx.recv() => assert!(matches!(event, Some(ModelEvent::Text(_)))),
        result = &mut generation => panic!("取消前意外终止：{result:?}"),
    }
    cancel.cancel();
    assert!(matches!(generation.await, Err(Error::Cancelled)));
    server.await.unwrap();
    assert!(rx.try_recv().is_err());
}
