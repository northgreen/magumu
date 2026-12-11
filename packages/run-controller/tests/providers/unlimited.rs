//! 三态次数配置与超过十次失败后的真实 HTTP 成功、取消和资源回收。
use super::*;
use proptest::prelude::*;
use serde_json::{Value, json};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    #[test]
    fn unlimited_retries_succeed_after_ten_and_cancel(
        failures in 11u32..20,
    ) {
        run(async move {
            for mode in 0..3 {
                for cancel in [false, true] {
                    exercise(failures, mode, cancel).await;
                }
            }
        });
    }

    #[test]
    fn finite_policy_and_inherited_rules_stop_at_exact_attempt(
        attempts in 1u32..24,
        inherited in any::<bool>(),
    ) {
        run(async move {
            let (rules, default) = if inherited {
                (
                    vec![json!({"id": "inherit", "http_status": [503]})],
                    Some(u64::from(attempts)),
                )
            } else {
                (
                    vec![json!({
                        "id": "finite", "http_status": [503],
                        "max_attempts": attempts
                    })],
                    None,
                )
            };
            super::rules::check_attempts(
                503, "{}", rules, default, attempts,
            ).await;
        });
    }
}

fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(10), future)
                .await
                .unwrap();
        }));
}

async fn exercise(failures: u32, mode: u8, cancel: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let server_stop = stop.clone();
    let server = tokio::task::spawn_local(async move {
        serve(listener, failures, cancel, server_stop).await
    });
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(1))
        .await
        .unwrap();
    let mut config = provider(format!("http://{address}/retry"));
    let retry = match mode {
        0 => json!({"max_attempts": null}),
        1 => json!({
            "max_attempts": null,
            "rules": [{"id": "inherit", "http_status": [503]}]
        }),
        _ => json!({
            "max_attempts": 1,
            "rules": [{
                "id": "unlimited", "http_status": [503],
                "max_attempts": null
            }]
        }),
    };
    config.retry = serde_json::from_value(retry).unwrap();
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
                messages: vec![Message::text("user", "retry probe")],
                tools: vec![],
                output_limit: Some(32),
            },
            tx,
            stop,
        )
        .await;
    if cancel {
        assert_eq!(result, Err(Error::Cancelled));
    } else {
        result.unwrap();
        let mut text = String::new();
        while let Some(event) = rx.recv().await {
            if let ModelEvent::Text(part) = event {
                text.push_str(&part);
            }
        }
        assert_eq!(text, "ok");
    }
    assert_eq!(server.await.unwrap(), failures + u32::from(!cancel));
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn serve(
    listener: TcpListener,
    failures: u32,
    cancel: bool,
    stop: CancellationToken,
) -> u32 {
    let total = failures + u32::from(!cancel);
    for attempt in 1..=total {
        let (mut socket, _) = listener.accept().await.unwrap();
        request(&mut socket).await;
        let response = if attempt <= failures {
            let delay = if cancel && attempt == failures { 60 } else { 0 };
            format!(
                "HTTP/1.1 503 Busy\r\nRetry-After: {delay}\r\n\
                 Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                SSE.len()
            )
        };
        socket.write_all(response.as_bytes()).await.unwrap();
        if cancel && attempt == failures {
            stop.cancel();
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
    total
}

#[test]
fn every_nullable_override_survives_serde_and_component_mapping() {
    for attempts in [None, Some(None), Some(Some(u64::MAX))] {
        let mut value = json!({"id": "override", "http_status": [503]});
        if let Some(limit) = attempts {
            value["max_attempts"] = json!(limit);
        }
        let original: RetryRule = serde_json::from_value(value).unwrap();
        assert_eq!(original.max_attempts, attempts);
        let wire = original.clone().into_value().unwrap();
        let restored = RetryRule::from_value(wire).unwrap();
        assert_eq!(restored.max_attempts, attempts);
        let json = serde_json::to_value(&restored).unwrap();
        assert_eq!(json.get("max_attempts").is_some(), attempts.is_some());
        let decoded: RetryRule = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.max_attempts, attempts);
    }
    let default: RetryPolicy = serde_json::from_value(json!({})).unwrap();
    assert_eq!(default.max_attempts, Some(1));
    for limit in [Value::Null, json!(11), json!(u64::MAX)] {
        let policy: RetryPolicy =
            serde_json::from_value(json!({"max_attempts": limit})).unwrap();
        let expected = policy.max_attempts;
        let wire = policy.into_value().unwrap();
        let restored = RetryPolicy::from_value(wire).unwrap();
        assert_eq!(restored.max_attempts, expected);
    }
}

#[test]
fn unlimited_policies_and_rules_preserve_authentication_hard_stops() {
    run(async {
        for status in [401, 403] {
            super::rules::check_attempts(
                status,
                r#"{"error":{"code":"busy"}}"#,
                vec![json!({
                    "id": "busy", "code": ["busy"], "max_attempts": null
                })],
                None,
                1,
            )
            .await;
        }
    });
}
