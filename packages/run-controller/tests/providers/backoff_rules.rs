//! 规则退避中的跨模型并发与真实流发布边界
use super::*;

#[tokio::test]
async fn rule_backoff_releases_the_shared_permit_and_cancel_drains_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (signal, ready) = tokio::sync::oneshot::channel();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert_eq!(request(&mut socket).await["model"], "remote-fast");
                let body = r#"{"error":{"code":"busy"}}"#;
                let response = format!(
                    "HTTP/1.1 409 Busy\r\nRetry-After: 60\r\n\
                Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                drop(socket);
                signal.send(()).unwrap();
                // fast 此时仍在规则退避，large 必须立即获得同一个并发槽。
                let (mut socket, _) = tokio::time::timeout(
                    Duration::from_millis(400),
                    listener.accept(),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(request(&mut socket).await["model"], "remote-large");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
                Connection: close\r\n\r\n{SSE}",
                    SSE.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                drop(socket);
                assert!(
                    tokio::time::timeout(
                        Duration::from_millis(80),
                        listener.accept()
                    )
                    .await
                    .is_err()
                );
            });
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            components::model_budget::install(&app, Some(4))
                .await
                .unwrap();
            let mut config = provider(format!("http://{address}/test"));
            config.retry.max_attempts = Some(1);
            config.retry.rules = vec![
                serde_json::from_value(serde_json::json!({
                    "id": "busy",
                    "code": ["busy"],
                    "max_attempts": 3,
                    "initial_delay_ms": 1000,
                    "max_delay_ms": 1000
                }))
                .unwrap(),
            ];
            let models = components::providers::install(&app, &[config])
                .await
                .unwrap();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let model = models["primary/fast"].clone();
            let fast = tokio::task::spawn_local(async move {
                let (tx, _rx) = tokio::sync::mpsc::channel(8);
                model
                    .generate(
                        ModelRequest {
                            audit: None,
                            thinking: None,
                            cache_key: None,
                            messages: vec![],
                            tools: vec![],
                            output_limit: Some(32),
                        },
                        tx,
                        stop,
                    )
                    .await
            });
            ready.await.unwrap();
            generate(models["primary/large"].clone()).await.unwrap();
            cancel.cancel();
            assert_eq!(
                tokio::time::timeout(Duration::from_millis(400), fast)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(Error::Cancelled)
            );
            server.await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn usage_or_end_before_transport_failure_prevents_replaying_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for frame in [
                concat!(
                    "data: {\"usage\":{\"prompt_tokens\":1,",
                    "\"completion_tokens\":0},\"choices\":[]}\n\n"
                ),
                "data: [DONE]\n\n",
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                Content-Length: 99999\r\nConnection: close\r\n\r\n{frame}"
                );
                let server = tokio::task::spawn_local(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    request(&mut socket).await;
                    socket.write_all(response.as_bytes()).await.unwrap();
                    drop(socket);
                    assert!(
                        tokio::time::timeout(
                            Duration::from_millis(80),
                            listener.accept()
                        )
                        .await
                        .is_err()
                    );
                });
                let app = Application::new();
                app.start().await.unwrap();
                components::adapter::install_builtin(&app).await.unwrap();
                components::model_budget::install(&app, Some(4))
                    .await
                    .unwrap();
                let mut config = provider(format!("http://{address}/test"));
                config.retry.transport_errors = true;
                let models = components::providers::install(&app, &[config])
                    .await
                    .unwrap();
                let (tx, mut rx) = tokio::sync::mpsc::channel(32);
                let result = models["primary/fast"]
                    .generate(
                        ModelRequest {
                            audit: None,
                            thinking: None,
                            cache_key: None,
                            messages: vec![],
                            tools: vec![],
                            output_limit: Some(32),
                        },
                        tx,
                        CancellationToken::new(),
                    )
                    .await;
                assert!(rx.recv().await.is_some(), "首个非文本事件实际发布");
                // DONE 提前完成合法；usage 后的截断必须保留明确传输错误。
                if frame.contains("usage") {
                    assert!(matches!(
                        result,
                        Err(Error::ModelTransport { .. })
                    ));
                }
                server.await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}
