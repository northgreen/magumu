use magumu_run_controller::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn provider(endpoint: String, limit: Value) -> ProviderConfig {
    serde_json::from_value(json!({
        "name": "local",
        "adapter": "openai-chat-completions",
        "endpoint": endpoint,
        "models": [{
            "name": "test",
            "model": "remote",
            "context_length": 32768,
            "max_output_tokens": null,
            "output_limit": limit,
            "output_reserve": 2048,
        }],
    }))
    .unwrap()
}
async fn request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = vec![];
    let mut block = [0; 4096];
    loop {
        let n = socket.read(&mut block).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&block[..n]);
        if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
            let length = String::from_utf8_lossy(&bytes[..end])
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|n| n.trim().parse::<usize>().ok())
                })
                .unwrap();
            if bytes.len() >= end + 4 + length {
                return serde_json::from_slice(
                    &bytes[end + 4..end + 4 + length],
                )
                .unwrap();
            }
        }
    }
}
#[test]
fn optional_limits_have_independent_budget_and_strict_validation() {
    let mut model = provider("http://localhost".into(), Value::Null)
        .models
        .remove(0);
    assert!(model.validate().is_ok());
    assert_eq!(model.output_reserve(), 2048);
    model.max_output_tokens = Some(8192);
    assert_eq!(model.output_limit(), Some(8192));
    model.output_limit = Some(128);
    assert_eq!(model.output_limit(), Some(128));
    assert_eq!(model.output_reserve(), 2048);
    assert!(model.validate().is_ok());
    for field in ["output_limit", "max_output_tokens", "output_reserve"] {
        for bad in [json!(0), json!(-1), json!(1.5), json!("4096")] {
            let mut value = serde_json::to_value(&model).unwrap();
            value[field] = bad;
            let parsed = serde_json::from_value::<ModelConfig>(value);
            assert!(
                parsed.is_err() || parsed.unwrap().validate().is_err(),
                "{field}"
            );
        }
    }
    let absent: ModelConfig = serde_json::from_value(
        json!({"name":"test","model":"remote","context_length":32768}),
    )
    .unwrap();
    assert!(absent.validate().is_ok());
    assert_eq!(absent.output_limit, None);
    assert_eq!(absent.output_reserve(), 4096);
    model.output_reserve = Some(32768);
    assert!(model.validate().is_err());
    model.output_reserve = Some(2048);
    model.max_output_tokens = Some(1024);
    assert!(model.validate().is_err());
}
#[tokio::test]
async fn uncapped_request_and_truncated_response_reach_real_agent_without_false_completion()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for (limit, reason, success) in [
            (Value::Null, "length", false),
            (json!(1024), "stop", true),
            (Value::Null, "content_filter", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let expected = limit.clone();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = request(&mut socket).await;
                if expected.is_null() {
                    assert!(
                        !body.as_object().unwrap().contains_key("max_tokens")
                    );
                } else {
                    assert_eq!(body["max_tokens"], expected);
                }
                let sse = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices":[{"delta":{"content":"VISIBLE_PARTIAL_TEXT"}}]}),
                    json!({"choices":[{"delta":{},"finish_reason":reason}]})
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            let definition = provider(format!("http://{address}"), limit);
            let models = components::providers::install(
                &app,
                std::slice::from_ref(&definition),
            )
            .await
            .unwrap();
            let mut config = AgentSettings::demo();
            config.providers = vec![definition];
            let client = start_in_application(
                app.clone(),
                config,
                models,
                Tools::in_application(app.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let dir = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "output".into(),
                    role: "reviewer".into(),
                    model: "local/test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "reply".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let state = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let s = client.snapshot().await.unwrap();
                    if matches!(
                        s.turns[&turn].execution.state,
                        TaskState::Failed | TaskState::Completed
                    ) {
                        return s;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let run = state.runs.values().next().unwrap();
            assert_eq!(run.text, "VISIBLE_PARTIAL_TEXT");
            if success {
                assert_eq!(run.state, RunState::Completed);
            } else {
                assert_eq!(run.state, RunState::Failed);
                assert!(
                    matches!(&run.error,Some(Error::ModelIncomplete{reason:why})if why.starts_with(reason))
                );
                assert!(
                    run.error
                        .as_ref()
                        .unwrap()
                        .to_string()
                        .contains("未完整结束")
                );
            }
            server.await.unwrap();
            client.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        }
    }
}
#[tokio::test]
async fn truncated_tool_arguments_are_never_published_as_executable_calls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        request(&mut socket).await;
        let body = format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": "bad",
                            "function": {
                                "name": "fs.patch",
                                "arguments": "{\"path\":"
                            }
                        }]
                    },
                    "finish_reason": "length"
                }]
            })
        );
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    let model = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        model: "test".into(),
        endpoint: format!("http://{address}"),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let result = model
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![],
                tools: vec![],
                output_limit: None,
            },
            tx,
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, Err(Error::ModelIncomplete { .. })));
    assert!(matches!(
        rx.recv().await,
        Some(ModelEvent::End(ModelFinish {
            reason: StopReason::Length,
            raw_reason: Some(raw)
        })) if raw == "length"
    ));
    assert!(rx.recv().await.is_none());
    server.await.unwrap();
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
