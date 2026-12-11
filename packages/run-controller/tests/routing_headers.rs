//! 本地随机端口验证两个 Adapter 的路由头、attempt 身份及诊断边界。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
use tracing::{Event, Subscriber, field::Visit, span};

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Fields>>>);

struct Visitor(Fields);
impl Visit for Visitor {
    fn record_debug(
        &mut self,
        field: &tracing::field::Field,
        value: &dyn fmt::Debug,
    ) {
        self.0.insert(field.name().into(), format!("{value:?}"));
    }
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.insert(field.name().into(), value.into());
    }
}
impl Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut visitor = Visitor(BTreeMap::new());
        event.record(&mut visitor);
        self.0.lock().unwrap().push(visitor.0);
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

async fn read_request(socket: &mut TcpStream) -> (Fields, Value) {
    let mut bytes = Vec::new();
    loop {
        let mut block = [0; 4096];
        let count = socket.read(&mut block).await.unwrap();
        assert!(count > 0, "HTTP 请求须完整到达");
        bytes.extend_from_slice(&block[..count]);
        assert!(bytes.len() <= 65536);
        let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") else {
            continue;
        };
        let headers: Fields = std::str::from_utf8(&bytes[..end])
            .unwrap()
            .lines()
            .skip(1)
            .map(|line| {
                let (name, value) = line.split_once(':').unwrap();
                (name.to_ascii_lowercase(), value.trim().to_owned())
            })
            .collect();
        let length: usize = headers["content-length"].parse().unwrap();
        if bytes.len() >= end + 4 + length {
            let body =
                serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                    .unwrap();
            return (headers, body);
        }
    }
}

fn response_headers(index: usize, secret: &str) -> String {
    match index {
        0 => "Retry-After: 600\r\n".into(),
        1 => format!(
            "x-request-id: {secret}\r\n\
             x-ratelimit-remaining-requests: 0\r\n\
             x-ratelimit-limit-requests: 100\r\n\
             x-ratelimit-reset-requests: 1m2.5s\r\n\
             x-ratelimit-remaining-tokens: 12\r\n\
             x-ratelimit-limit-tokens: 200\r\n\
             x-ratelimit-reset-tokens: 5ms\r\n"
        ),
        2 => format!(
            "x-request-id: {}\r\n\
             Retry-After: {secret}\r\n\
             x-ratelimit-remaining-requests: {secret}\r\n\
             x-ratelimit-reset-tokens: 1s{secret}\r\n\
             x-ratelimit-limit-tokens: 18446744073709551616\r\n\
             x-private-body: BODY_LEAK_SENTINEL\r\n",
            "OVERSIZED_HEADER_SENTINEL".repeat(80),
        ),
        3 => format!(
            "x-request-id: invalid request identifier\r\n\
             Retry-After: {}\r\n\
             x-ratelimit-remaining-requests: -1\r\n\
             x-ratelimit-reset-requests: 1s1m\r\n",
            magumu_model::edge::http_date(std::time::SystemTime::now()),
        ),
        4 => format!(
            "x-request-id: {}\r\n\
             Retry-After: 86400\r\n\
             x-ratelimit-limit-tokens: 18446744073709551615\r\n\
             x-ratelimit-reset-requests: 24h\r\n\
             x-ratelimit-reset-tokens: 0ms\r\n",
            "req.safe-_".repeat(12) + "12345678",
        ),
        _ => format!(
            "x-request-id: {}\r\n\
             Retry-After: 86401\r\n\
             x-ratelimit-remaining-tokens: +1\r\n\
             x-ratelimit-limit-tokens: 12.5\r\n\
             x-ratelimit-reset-tokens: 24h0.001ms\r\n",
            "x".repeat(129),
        ),
    }
}

async fn serve(
    listener: TcpListener,
    responses: bool,
    secret: String,
) -> Vec<(Fields, Value)> {
    let mut requests = Vec::new();
    for index in 0..6 {
        let (mut socket, _) = listener.accept().await.unwrap();
        requests.push(read_request(&mut socket).await);
        let status = if index == 0 { "503 Retry" } else { "200 OK" };
        let body = if index == 0 {
            String::new()
        } else if responses {
            format!(
                "data: {}\n\n",
                json!({
                    "type": "response.completed",
                    "response": {"status": "completed", "output": []}
                })
            )
        } else {
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({
                    "choices": [{"delta": {}, "finish_reason": "stop"}]
                })
            )
        };
        let headers = response_headers(index, &secret);
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\n\
             {headers}Content-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len(),
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }
    requests
}

fn provider(
    endpoint: &str,
    responses: bool,
    enabled: bool,
    secret: &str,
) -> ProviderConfig {
    let mut document = json!({
        "name": if enabled { "enabled" } else { "disabled" },
        "adapter": if responses {
            "openai-responses"
        } else {
            "openai-chat-completions"
        },
        "endpoint": endpoint,
        "api_key": secret,
        "options": {"prompt_cache": {"routing_headers": enabled}},
        "retry": {
            "max_attempts": 2, "initial_delay_ms": 1, "max_delay_ms": 1
        },
        "models": [{
            "name": "test", "model": "remote", "context_length": 32768,
            "max_output_tokens": 4096
        }]
    });
    if responses && enabled {
        document["options"]["prompt_cache"]["retention"] = json!("short");
        document["options"]["prompt_cache"]["responses"] = json!({
            "mode": "explicit", "ttl": "30m", "policy": "stable_prefix",
        });
    }
    serde_json::from_value(document).unwrap()
}

async fn scenario(responses: bool) {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint = format!("http://{address}/v1/local");
    let secret = format!("credential_{}_{}", address.port(), responses);
    let server =
        tokio::task::spawn_local(serve(listener, responses, secret.clone()));
    let app = Application::new();
    app.start().await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let providers = [
        provider(&endpoint, responses, true, &secret),
        provider(&endpoint, responses, false, &secret),
    ];
    let models = components::providers::install(&app, &providers)
        .await
        .unwrap();
    let project = format!("project-{}", address.port());
    let scope = prompt_cache_scope(&project, 1, "conversation");
    let changed = prompt_cache_scope(&project, 2, "conversation");
    for (name, key) in [
        ("enabled/test", scope.clone()),
        ("enabled/test", scope.clone()),
        ("enabled/test", changed.clone()),
        ("enabled/test", None),
        ("disabled/test", scope.clone()),
    ] {
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        models[name]
            .generate(
                ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: key,
                    messages: vec![
                        Message::text("developer", "STABLE_PREFIX_SENTINEL"),
                        Message::text("user", "BODY_LEAK_SENTINEL"),
                    ],
                    tools: vec![],
                    output_limit: Some(20),
                },
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        while rx.recv().await.is_some() {}
    }
    let requests = server.await.unwrap();
    assert_requests(&requests, scope.as_deref(), changed.as_deref());
    assert_diagnostics(&capture, &requests, &secret);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

fn assert_requests(
    requests: &[(Fields, Value)],
    scope: Option<&str>,
    changed: Option<&str>,
) {
    assert_eq!(requests.len(), 6, "包括一次真实 503 重试");
    let mut ids = BTreeSet::new();
    for (index, (headers, body)) in requests.iter().enumerate() {
        let id = &headers["x-client-request-id"];
        assert_eq!(id.len(), 36);
        assert!(id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }));
        assert_eq!(&id[14..15], "4");
        assert!(b"89ab".contains(&id.as_bytes()[19]));
        assert!(ids.insert(id), "每次 HTTP 的诊断 ID 独立");
        assert!(!body.to_string().contains(id));
        assert!(!headers.contains_key("session_id"));
        assert!(!headers.contains_key("thread_id"));
        if body.get("input").is_some() {
            assert_eq!(body["store"], false);
            assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
            if index < 5 {
                assert_eq!(
                    body["prompt_cache_options"],
                    json!({
                        "mode": "explicit", "ttl": "30m",
                    })
                );
                assert_eq!(
                    body["input"][0]["content"][0]["prompt_cache_breakpoint"],
                    json!({"mode": "explicit"}),
                );
                assert!(
                    body["input"][1]["content"][0]
                        .get("prompt_cache_breakpoint")
                        .is_none()
                );
                assert!(body.get("policy").is_none());
            } else {
                assert!(body.get("prompt_cache_options").is_none());
            }
        }
        let expected = match index {
            0..=2 => scope,
            3 => changed,
            _ => None,
        };
        for name in ["session-id", "thread-id"] {
            assert_eq!(headers.get(name).map(String::as_str), expected);
        }
    }
    assert_ne!(scope, changed);
}

fn assert_diagnostics(
    capture: &Capture,
    requests: &[(Fields, Value)],
    secret: &str,
) {
    let events = capture.0.lock().unwrap();
    let headers: Vec<_> = events
        .iter()
        .filter(|fields| {
            fields.get("event").map(String::as_str)
                == Some("model_response_headers")
        })
        .collect();
    assert_eq!(headers.len(), 6);
    for (event, (request, _)) in headers.iter().zip(requests) {
        assert_eq!(event["client_request_id"], request["x-client-request-id"]);
    }
    assert_eq!(headers[0]["retry_after_ms"], "600000");
    // 凭据先脱敏再摘要；原响应头仅用于传输，日志只保留关联摘要。
    use sha2::{Digest, Sha256};
    let redacted_id = format!("sha256:{:x}", Sha256::digest(b"[REDACTED]"));
    assert_eq!(headers[1]["server_request_id"], redacted_id);
    for (field, value) in [
        ("ratelimit_remaining_requests", "0"),
        ("ratelimit_limit_requests", "100"),
        ("ratelimit_reset_requests_ms", "62500"),
        ("ratelimit_remaining_tokens", "12"),
        ("ratelimit_limit_tokens", "200"),
        ("ratelimit_reset_tokens_ms", "5"),
    ] {
        assert_eq!(headers[1][field], value);
    }
    for field in [
        "server_request_id",
        "retry_after_ms",
        "ratelimit_remaining_requests",
        "ratelimit_reset_tokens_ms",
        "ratelimit_limit_tokens",
    ] {
        assert!(!headers[2].contains_key(field));
    }
    assert!(!headers[3].contains_key("server_request_id"));
    assert!(!headers[3].contains_key("ratelimit_remaining_requests"));
    assert!(!headers[3].contains_key("ratelimit_reset_requests_ms"));
    assert!(headers[3].contains_key("retry_after_unix_seconds"));
    let safe_id = "req.safe-_".repeat(12) + "12345678";
    let safe_digest =
        format!("sha256:{:x}", Sha256::digest(safe_id.as_bytes()));
    assert_eq!(headers[4]["server_request_id"], safe_digest);
    assert_eq!(headers[4]["retry_after_ms"], "86400000");
    assert_eq!(headers[4]["ratelimit_reset_requests_ms"], "86400000");
    assert_eq!(headers[4]["ratelimit_reset_tokens_ms"], "0");
    assert_eq!(headers[4]["ratelimit_limit_tokens"], u64::MAX.to_string(),);
    for field in [
        "server_request_id",
        "retry_after_ms",
        "ratelimit_remaining_tokens",
        "ratelimit_limit_tokens",
        "ratelimit_reset_tokens_ms",
    ] {
        assert!(!headers[5].contains_key(field));
    }
    let text = format!("{events:?}");
    assert!(!text.contains(&safe_id), "原始关联头不得进入诊断日志");
    for forbidden in [
        secret,
        "BODY_LEAK_SENTINEL",
        "OVERSIZED_HEADER_SENTINEL",
        "invalid request identifier",
    ] {
        assert!(!text.contains(forbidden));
    }
}

#[tokio::test]
async fn chat_routing_and_diagnostics_are_attempt_scoped() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), scenario(false))
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn responses_routing_and_diagnostics_are_attempt_scoped() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), scenario(true))
                .await
                .unwrap();
        })
        .await;
}
