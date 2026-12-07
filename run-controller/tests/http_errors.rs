//! 回环 HTTP 验证状态码与有界可行动错误详情，不读取真实凭据
use magumu_run_controller::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn provider_rejections_keep_status_and_bounded_actionable_details() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (status, body, expected) in [
                (
                    400,
                    concat!(
                        r#"{"error":{"message":"Supported model: deepseek-flash; "#,
                        r#"invalid model supplied"}}"#
                    )
                    .to_owned(),
                    "Supported model",
                ),
                (
                    401,
                    r#"{"message":"Invalid API key"}"#.to_owned(),
                    "Invalid API key",
                ),
                (502, "upstream unavailable".into(), "服务端未提供错误详情"),
                (429, String::new(), "服务端未提供错误详情"),
                (500, "x".repeat(20000), "服务端未提供错误详情"),
                (
                    503,
                    format!(
                        r#"{{"error":{{"code":"busy","message":"{}"}}}}"#,
                        "x".repeat(3000)
                    ),
                    "xxx",
                ),
                (
                    503,
                    format!(
                        r#"{{"error":{{"code":"busy","message":"{}"}}}}"#,
                        "SECRET_BODY_SENTINEL".repeat(1000)
                    ),
                    "服务端未提供错误详情",
                ),
            ] {
                // 准备：每个状态使用独立的本地监听器及响应体。
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let server = tokio::task::spawn_local(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut request = [0; 8192];
                    assert!(socket.read(&mut request).await.unwrap() > 0);
                    let header = format!(
                        "HTTP/1.1 {status} Error\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n",
                        body.len()
                    );
                    socket.write_all(header.as_bytes()).await.unwrap();
                    let _ = socket.write_all(body.as_bytes()).await;
                });
                let model = HttpModel::new(&HttpModelSettings {
                    name: "local".into(),
                    model: "wrong-name".into(),
                    endpoint: format!("http://{address}/v1/chat/completions"),
                    api_key_env: None,
                    api_key: None,
                    timeouts: Default::default(),
                })
                .unwrap();
                let (tx, _) = tokio::sync::mpsc::channel(4);

                // 触发：真实 HTTP 失败必须仍保留结构化状态码。
                let error = model
                    .generate(
                        ModelRequest {
                            audit: None,
                            thinking: None,
                            cache_key: None,
                            messages: vec![Message::text("user", "hello")],
                            tools: vec![],
                            output_limit: Some(32),
                        },
                        tx,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap_err();

                // 断言与回收：详情有界，但仍可识别服务端建议。
                assert!(matches!(
                    &error,
                    Error::ModelHttp { status: code, message, .. }
                        if *code == status
                            && message.contains(expected)
                            && message.chars().count() <= 2048
                ));
                assert!(error.to_string().contains(&format!("HTTP {status}")));
                assert!(
                    !serde_json::to_string(&error)
                        .unwrap()
                        .contains("SECRET_BODY_SENTINEL")
                );
                server.await.unwrap();
            }
        })
        .await;
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
