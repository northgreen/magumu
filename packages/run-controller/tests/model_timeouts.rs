use magumu_run_controller::*;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
async fn read_request(socket: &mut TcpStream) {
    let mut bytes = vec![];
    let mut chunk = [0; 4096];
    loop {
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            let headers = String::from_utf8_lossy(&bytes[..end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return;
            }
        }
    }
}
fn model(
    address: std::net::SocketAddr,
    timeouts: ModelTimeouts,
    tls: bool,
) -> HttpModel {
    HttpModel::new(&HttpModelSettings {
        name: "local".into(),
        endpoint: format!(
            "{}://{address}/test",
            if tls { "https" } else { "http" }
        ),
        model: "test".into(),
        api_key_env: None,
        api_key: None,
        timeouts,
    })
    .unwrap()
}
async fn generate(model: &HttpModel, cancel: CancellationToken) -> Result<()> {
    let (tx, _rx) = tokio::sync::mpsc::channel(32);
    model
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![Message::text("user", "local test")],
                tools: vec![],
                output_limit: Some(100),
            },
            tx,
            cancel,
        )
        .await
}
const HEADERS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
const FRAME: &[u8] =
    b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n";
const DONE: &[u8] =
    b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
#[tokio::test]
async fn active_stream_resets_idle_deadline_and_has_no_request_total_deadline()
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        socket.write_all(HEADERS).await.unwrap();
        for _ in 0..10 {
            socket.write_all(FRAME).await.unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        socket.write_all(DONE).await.unwrap();
    });
    let model = model(
        address,
        ModelTimeouts {
            connect_ms: Some(1000),
            response_headers_ms: Some(200),
            read_idle_ms: Some(200),
        },
        false,
    );
    let start = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(3),
        generate(&model, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(start.elapsed() >= Duration::from_millis(400));
    server.await.unwrap();
}
#[tokio::test]
async fn header_wait_and_stream_idle_have_distinct_typed_errors() {
    for headers in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            if headers {
                socket.write_all(HEADERS).await.unwrap();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let model = model(
            address,
            ModelTimeouts {
                connect_ms: Some(500),
                response_headers_ms: Some(if headers { 500 } else { 40 }),
                read_idle_ms: Some(40),
            },
            false,
        );
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            generate(&model, CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(
            error,
            Error::ModelTimeout {
                phase: if headers {
                    ModelTimeoutPhase::ResponseBody
                } else {
                    ModelTimeoutPhase::ResponseHeaders
                },
                timeout_ms: 40
            }
        );
        server.abort();
        let _ = server.await;
    }
}
#[tokio::test]
async fn tls_connect_timeout_is_independent_from_stream_read_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hello = [0; 4096];
        assert!(socket.read(&mut hello).await.unwrap() > 0);
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let model = model(
        address,
        ModelTimeouts {
            connect_ms: Some(50),
            response_headers_ms: None,
            read_idle_ms: Some(1),
        },
        true,
    );
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            generate(&model, CancellationToken::new())
        )
        .await
        .unwrap()
        .unwrap_err(),
        Error::ModelTimeout {
            phase: ModelTimeoutPhase::Connect,
            timeout_ms: 50
        }
    );
    server.abort();
    let _ = server.await;
}
#[tokio::test]
async fn null_deadlines_allow_delayed_headers_and_body_but_still_obey_user_cancel()
 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        socket.write_all(HEADERS).await.unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        socket.write_all(FRAME).await.unwrap();
        socket.write_all(DONE).await.unwrap();
    });
    let unlimited = ModelTimeouts {
        connect_ms: None,
        response_headers_ms: None,
        read_idle_ms: None,
    };
    let model = model(address, unlimited.clone(), false);
    tokio::time::timeout(
        Duration::from_secs(2),
        generate(&model, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    server.await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request(&mut socket).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    });
    let model = HttpModel::new(&HttpModelSettings {
        name: "cancel".into(),
        endpoint: format!("http://{address}/test"),
        model: "test".into(),
        api_key_env: None,
        api_key: None,
        timeouts: unlimited,
    })
    .unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        stop.cancel();
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), generate(&model, cancel))
            .await
            .unwrap(),
        Err(Error::Cancelled)
    );
    server.abort();
    let _ = server.await;
}
#[test]
fn strict_timeout_config_preserves_omitted_defaults_and_explicit_null() {
    let base = serde_json::json!({"name":"local","endpoint":"http://127.0.0.1/test","model":"test"});
    let omitted: HttpModelSettings =
        serde_json::from_value(base.clone()).unwrap();
    assert_eq!(omitted.timeouts, ModelTimeouts::default());
    let mut config = base.clone();
    config["timeouts"] = serde_json::json!({"connect_ms":null,"response_headers_ms":null,"read_idle_ms":null});
    let parsed: HttpModelSettings = serde_json::from_value(config).unwrap();
    assert_eq!(
        parsed.timeouts,
        ModelTimeouts {
            connect_ms: None,
            response_headers_ms: None,
            read_idle_ms: None
        }
    );
    for invalid in [
        serde_json::json!({"read_idle_ms":0}),
        serde_json::json!({"connect_ms":-1}),
        serde_json::json!({"connect_ms":1.2}),
        serde_json::json!({"typo":100}),
        serde_json::Value::Null,
    ] {
        let mut config = base.clone();
        config["timeouts"] = invalid;
        let parsed = serde_json::from_value::<HttpModelSettings>(config);
        assert!(parsed.is_err() || HttpModel::new(&parsed.unwrap()).is_err());
    }
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
