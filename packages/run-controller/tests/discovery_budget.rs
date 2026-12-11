//! 发现与真实生成共享 Provider 并发；排队取消不得建立第二条连接。
use magumu_run_controller::*;
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn discovery_and_generation_share_slot_and_queue_cancellation() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}
async fn scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Rc::new(Cell::new(0));
    let observed = requests.clone();
    let server = tokio::task::spawn_local(async move {
        for index in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            observed.set(observed.get() + 1);
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
                request.push(byte[0]);
            }
            assert!(request.starts_with(b"GET /models "));
            if index == 0 {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{",
                    )
                    .await
                    .unwrap();
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
            } else {
                let body = r#"{"data":[{"id":"candidate"}]}"#;
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len(),
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        }
    });
    let provider: ProviderConfig = serde_json::from_value(serde_json::json!({
        "name":"shared", "adapter":"openai-chat-completions",
        "endpoint":format!("http://{address}/generate"), "max_concurrent":1,
        "discovery":{"endpoint":format!("http://{address}/models")},
        "models":[{"name":"active","model":"active",
            "context_length":8192,"max_output_tokens":128}]
    }))
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let active = CancellationToken::new();
    let first = tokio::task::spawn_local({
        let app = app.clone();
        let provider = provider.clone();
        let cancel = active.clone();
        async move { discovery::refresh(&app, &provider, cancel).await }
    });
    while requests.get() == 0 {
        tokio::task::yield_now().await;
    }
    let queued = CancellationToken::new();
    let second = tokio::task::spawn_local({
        let app = app.clone();
        let provider = provider.clone();
        let cancel = queued.clone();
        async move { discovery::refresh(&app, &provider, cancel).await }
    });
    let generation_cancel = CancellationToken::new();
    let generation = tokio::task::spawn_local({
        let model = models["shared/active"].clone();
        let cancel = generation_cancel.clone();
        async move {
            let (sender, _receiver) = tokio::sync::mpsc::channel(4);
            model
                .generate(
                    ModelRequest {
                        audit: None,
                        thinking: None,
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: Some(128),
                    },
                    sender,
                    cancel,
                )
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(requests.get(), 1);
    queued.cancel();
    generation_cancel.cancel();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .unwrap()
            .unwrap(),
        Err(Error::Cancelled)
    ));
    let generation_result =
        tokio::time::timeout(Duration::from_secs(2), generation)
            .await
            .unwrap()
            .unwrap();
    assert!(
        matches!(generation_result, Err(Error::Cancelled)),
        "{generation_result:?}"
    );
    assert_eq!(requests.get(), 1);
    active.cancel();
    assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));
    let result = discovery::refresh(&app, &provider, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.models[0].id, "candidate");
    server.await.unwrap();
    app.shutdown().await.unwrap();
}
