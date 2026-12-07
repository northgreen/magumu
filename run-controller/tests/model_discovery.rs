//! 真实本地HTTP经公开组件协议发现，不调用生成或付费网络。
use magumu_run_controller::{
    discovery::{self, cache},
    *,
};
use proptest::prelude::*;
use serde_json::json;
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

struct Server {
    task: tokio::task::JoinHandle<()>,
    requests: Rc<RefCell<Vec<String>>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
/// 每个连接读取一个请求；测试fixture生命周期只拥有自己的监听任务。
fn serve(
    listener: TcpListener,
    replies: Vec<(u16, String, &'static str)>,
) -> Server {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let task = tokio::task::spawn_local(serve_replies(
        listener,
        replies,
        requests.clone(),
    ));
    Server { task, requests }
}
async fn serve_replies(
    listener: TcpListener,
    replies: Vec<(u16, String, &'static str)>,
    captured: Rc<RefCell<Vec<String>>>,
) {
    for (status, body, extra) in replies {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            if stream.read(&mut byte).await.unwrap() == 0 {
                break;
            }
            request.push(byte[0]);
        }
        captured
            .borrow_mut()
            .push(String::from_utf8(request).unwrap());
        let response = format!(
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\
                 Content-Type: application/json\r\n\
                 Connection: close\r\n{extra}\r\n{body}",
            body.len(),
        );
        if extra == "stall" {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{")
                .await
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        } else {
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    }
}
fn provider(address: std::net::SocketAddr) -> ProviderConfig {
    serde_json::from_value(json!({
        "name":"test", "adapter":"openai-chat-completions",
        "endpoint":format!("http://{address}/must-not-generate"),
        "discovery":{"endpoint":format!("http://{address}/v1/models")},
        "retry":{"max_attempts":2,"initial_delay_ms":1,"max_delay_ms":5},
        "models":[{"name":"active","model":"active",
            "context_length":8192,"max_output_tokens":128}]
    }))
    .unwrap()
}
async fn application(provider: &ProviderConfig) -> Application {
    let application = Application::new();
    application.start().await.unwrap();
    components::adapter::install_builtin(&application)
        .await
        .unwrap();
    components::providers::install(
        &application,
        std::slice::from_ref(provider),
    )
    .await
    .unwrap();
    application
}
async fn close(application: &Application) {
    application.shutdown().await.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]

    #[test]
    fn discovery_rule_limit_overrides_the_opposite_policy(
        failures in 11usize..15,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                for limited_rule in [false, true] {
                    let listener = TcpListener::bind("127.0.0.1:0")
                        .await.unwrap();
                    let mut provider = provider(
                        listener.local_addr().unwrap(),
                    );
                    provider.retry = serde_json::from_value(json!({
                        "max_attempts": if limited_rule {
                            serde_json::Value::Null
                        } else { json!(1) },
                        "initial_delay_ms": 1,
                        "max_delay_ms": 5,
                        "rules": [{
                            "id": "discovery-limit",
                            "http_status": [429],
                            "max_attempts": if limited_rule {
                                json!(1)
                            } else { serde_json::Value::Null },
                        }],
                    })).unwrap();
                    let application = application(&provider).await;
                    let mut replies = vec![
                        (429, "{}".into(), "Retry-After: 0\r\n"); failures
                    ];
                    replies.push((200, json!({
                        "data": [{"id": "recovered"}]
                    }).to_string(), ""));
                    let server = serve(listener, replies);
                    let result = tokio::time::timeout(
                        Duration::from_secs(5),
                        discovery::refresh(&application, &provider,
                            CancellationToken::new()),
                    ).await.unwrap();
                    if limited_rule {
                        assert!(matches!(result,
                            Err(Error::ModelHttp { status: 429, .. })));
                        assert_eq!(server.requests.borrow().len(), 1);
                    } else {
                        assert_eq!(result.unwrap().models[0].id,
                            "recovered");
                        assert_eq!(server.requests.borrow().len(),
                            failures + 1);
                    }
                    close(&application).await;
                    assert_eq!(application.executor().live_endpoints(), 0);
                }
            }));
    }

    #[test]
    fn unlimited_discovery_survives_more_than_ten_failures(
        failures in 11usize..15,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await.unwrap();
                let mut provider = provider(listener.local_addr().unwrap());
                provider.retry.max_attempts = None;
                let application = application(&provider).await;
                let directory = tempfile::tempdir().unwrap();
                let mut replies = vec![
                    (429, "{}".into(), "Retry-After: 0\r\n"); failures
                ];
                replies.push((
                    200, json!({"data": [{"id": "recovered"}]}).to_string(),
                    "",
                ));
                let server = serve(listener, replies);
                let snapshot = tokio::time::timeout(
                    Duration::from_secs(5),
                    cache::refresh(
                        &application, directory.path(), &provider,
                        CancellationToken::new(),
                    ),
                ).await.unwrap().unwrap();
                assert_eq!(snapshot.candidates.models[0].id, "recovered");
                assert_eq!(server.requests.borrow().len(), failures + 1);
                close(&application).await;
                assert_eq!(application.executor().live_endpoints(), 0);
            }));
    }
}

#[tokio::test]
async fn startup_offline_refresh_pages_deduplicate_retry_and_keep_old_cache() {
    tokio::task::LocalSet::new()
        .run_until(startup_scenario())
        .await;
}
async fn startup_scenario() {
    // 预留地址后关闭监听；启动时没有任何服务器可供探测。
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let provider = provider(address);
    let application = application(&provider).await;
    let directory = tempfile::tempdir().unwrap();
    assert!(cache::load(directory.path(), &provider).unwrap().is_none());
    let listener = TcpListener::bind(address).await.unwrap();
    let server = serve(
        listener,
        vec![
            (429, "{}".into(), "Retry-After: 0\r\n"),
            (
                200,
                json!({"data":[{"id":"org/a"},{"id":"same"}],
                "has_more":true,"last_id":"same"})
                .to_string(),
                "",
            ),
            (
                200,
                json!({"data":[{"id":"same"},{"id":"org/b"}]}).to_string(),
                "",
            ),
            (401, "credential should not appear".into(), ""),
        ],
    );
    assert!(server.requests.borrow().is_empty());
    let snapshot = cache::refresh(
        &application,
        directory.path(),
        &provider,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!snapshot.stale);
    assert_eq!(snapshot.candidates.pages, 2);
    assert_eq!(
        snapshot
            .candidates
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["org/a", "same", "org/b"]
    );
    let encoded = serde_json::to_value(&snapshot.candidates.models[0]).unwrap();
    assert_eq!(encoded, json!({"id":"org/a"}));
    let before =
        std::fs::read(cache::path(directory.path(), &provider)).unwrap();
    let error = cache::refresh(
        &application,
        directory.path(),
        &provider,
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::ModelHttp { status: 401, .. }));
    assert_eq!(
        before,
        std::fs::read(cache::path(directory.path(), &provider)).unwrap()
    );
    assert!(
        cache::load(directory.path(), &provider)
            .unwrap()
            .unwrap()
            .stale
    );
    assert_eq!(server.requests.borrow().len(), 4, "401不重试、不切模型");
    assert!(
        server.requests.borrow()[2].starts_with("GET /v1/models?after=same ")
    );
    assert!(
        server
            .requests
            .borrow()
            .iter()
            .all(|r| !r.contains("must-not-generate"))
    );
    assert!(
        application
            .provider(&components::model::interface("test/active"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        application
            .provider(&components::model::interface("test/org/a"))
            .await
            .unwrap()
            .is_none()
    );
    close(&application).await;
}

#[tokio::test]
async fn pagination_cancel_releases_http_and_preserves_cache() {
    tokio::task::LocalSet::new()
        .run_until(cancel_scenario())
        .await;
}
async fn cancel_scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let application = application(&provider).await;
    let directory = tempfile::tempdir().unwrap();
    let old = discovery::Candidates {
        pages: 1,
        models: vec![discovery::Candidate { id: "old".into() }],
    };
    cache::store(directory.path(), &provider, old).unwrap();
    let server = serve(
        listener,
        vec![
            (
                200,
                json!({"data":[{"id":"first"}],"has_more":true}).to_string(),
                "",
            ),
            (200, "".into(), "stall"),
        ],
    );
    let cancel = CancellationToken::new();
    let cancellation = cancel.clone();
    let requests = server.requests.clone();
    let canceller = tokio::task::spawn_local(async move {
        while requests.borrow().len() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        cancellation.cancel();
    });
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        cache::refresh(&application, directory.path(), &provider, cancel),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    canceller.await.unwrap();
    assert_eq!(
        cache::load(directory.path(), &provider)
            .unwrap()
            .unwrap()
            .candidates
            .models[0]
            .id,
        "old"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while !server.task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    close(&application).await;
}

#[tokio::test]
async fn limits_cycles_cross_origin_redirect_and_timeouts_are_closed_failures()
{
    tokio::task::LocalSet::new()
        .run_until(limits_scenario())
        .await;
}
async fn limits_scenario() {
    let cases = vec![
        ("bytes", json!({"data":[{"id":"a"}]}), 200, ""),
        ("entries", json!({"data":[{"id":"a"},{"id":"a"}]}), 200, ""),
        (
            "pages",
            json!({"data":[{"id":"a"}],"has_more":true}),
            200,
            "",
        ),
        (
            "origin",
            json!({"data":[],"next_page":"http://127.0.0.1:1/secret"}),
            200,
            "",
        ),
        (
            "redirect",
            json!({}),
            302,
            "Location: http://127.0.0.1:1/secret\r\n",
        ),
        (
            "cycle",
            json!({"data":[],"next_page":"/v1/models"}),
            200,
            "",
        ),
        ("timeout", json!({}), 200, "stall"),
    ];
    for (case, body, status, extra) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut provider = provider(listener.local_addr().unwrap());
        let settings = provider.discovery.as_mut().unwrap();
        match case {
            "bytes" => settings.max_bytes = 4,
            "entries" => settings.max_entries = 1,
            "pages" => settings.max_pages = 1,
            "timeout" => provider.timeouts.read_idle_ms = Some(5),
            _ => {}
        }
        let application = application(&provider).await;
        let server = serve(listener, vec![(status, body.to_string(), extra)]);
        let result = discovery::refresh(
            &application,
            &provider,
            CancellationToken::new(),
        )
        .await;
        assert!(result.is_err(), "{case}");
        assert_eq!(server.requests.borrow().len(), 1, "{case}");
        close(&application).await;
    }
}
