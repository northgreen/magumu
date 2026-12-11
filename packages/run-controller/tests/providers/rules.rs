//! 有序重试规则的真实 HTTP 验收；所有连接只使用本地回环
use super::*;
use serde_json::{Value, json};

fn rule(value: Value) -> RetryRule {
    serde_json::from_value(value).unwrap()
}

#[test]
fn invalid_rules_fail_during_configuration_before_network_or_install() {
    for value in [
        json!({"id":"bad", "message_regex":"["}),
        json!({"id":"bad", "message_regex":"a".repeat(1025)}),
        json!({"id":"bad"}),
        json!({"id":"bad", "http_status":[]}),
        json!({"id":"bad", "http_status":[401]}),
        json!({"id":"bad", "http_status":[403]}),
        json!({"id":"bad", "http_status":[600]}),
        json!({"id":"bad", "code":["has spaces"]}),
        json!({"id":"bad", "code":["busy"], "max_attempts":0}),
        json!({"id":"bad", "code":["busy"], "initial_delay_ms":21}),
    ] {
        let mut config = AgentSettings::demo();
        let mut provider = provider("http://127.0.0.1:9/test".into());
        provider.retry.rules = vec![rule(value)];
        config.providers = vec![provider];
        assert!(matches!(
            AgentSettings::parse(&serde_json::to_string(&config).unwrap()),
            Err(Error::Configuration(_))
        ));
    }
    let mut config = provider("http://127.0.0.1:9/test".into());
    config.retry.rules = vec![rule(json!({"id":"same", "code":["busy"]})); 2];
    assert!(config.validate().is_err());
}

#[tokio::test]
async fn code_message_and_first_match_rules_count_actual_http_attempts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let code = json!({"id":"code", "code":["busy"], "max_attempts":2});
            let message = json!({
                "id": "message",
                "message_regex": "try later",
                "max_attempts": 2
            });
            let and = json!({"id":"and", "http_status":[409], "code":["busy"],
            "message_regex":"try later", "max_attempts":2});
            let stop = json!({"id":"stop", "code":["busy"], "max_attempts":1});
            for (status, body, rules, default, expected) in [
                (
                    409,
                    r#"{"error":{"code":"busy","message":"other"}}"#,
                    vec![code.clone()],
                    1,
                    2,
                ),
                (
                    409,
                    r#"{"error":{"message":"try later"}}"#,
                    vec![message.clone()],
                    1,
                    2,
                ),
                (
                    409,
                    r#"{"error":{"code":"busy","message":"try later"}}"#,
                    vec![and.clone()],
                    1,
                    2,
                ),
                (
                    409,
                    r#"{"error":{"code":"busy","message":"other"}}"#,
                    vec![and.clone()],
                    1,
                    1,
                ),
                (
                    409,
                    r#"{"error":{"code":"other","message":"try later"}}"#,
                    vec![and.clone()],
                    1,
                    1,
                ),
                (
                    500,
                    r#"{"error":{"code":"busy","message":"try later"}}"#,
                    vec![and],
                    1,
                    1,
                ),
                (
                    409,
                    r#"{"error":{"code":"busy"}}"#,
                    vec![stop, code.clone()],
                    3,
                    1,
                ),
                (
                    503,
                    r#"{"error":{"code":"other"}}"#,
                    vec![code.clone()],
                    3,
                    3,
                ),
                (
                    401,
                    r#"{"error":{"code":"busy","message":"try later"}}"#,
                    vec![code.clone(), message.clone()],
                    3,
                    1,
                ),
                (
                    403,
                    r#"{"error":{"code":"busy","message":"try later"}}"#,
                    vec![code.clone(), message],
                    3,
                    1,
                ),
                (
                    409,
                    r#"{"error":{"code":42,"message":"busy"}}"#,
                    vec![code.clone()],
                    1,
                    1,
                ),
                (409, "secret-raw-SENTINEL", vec![code], 1, 1),
            ] {
                check_attempts(status, body, rules, Some(default), expected)
                    .await;
            }
        })
        .await;
}

pub(super) async fn check_attempts(
    status: u16,
    body: &str,
    rules: Vec<Value>,
    default: Option<u64>,
    expected: u32,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let response = format!(
        "HTTP/1.1 {status} Error\r\nRetry-After: 0\r\nContent-Length: {}\r\n\
        Connection: close\r\n\r\n{body}",
        body.len()
    );
    let server = tokio::task::spawn_local(async move {
        let mut count = 0;
        for _ in 0..expected {
            let accepting = listener.accept();
            let (mut socket, _) =
                tokio::time::timeout(Duration::from_secs(2), accepting)
                    .await
                    .unwrap()
                    .unwrap();
            request(&mut socket).await;
            count += 1;
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        count
    });
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let mut config = provider(format!("http://{address}/test"));
    config.retry.max_attempts = default;
    config.retry.rules = rules.into_iter().map(rule).collect();
    let models = components::providers::install(&app, &[config])
        .await
        .unwrap();
    let error = generate(models["primary/fast"].clone()).await.unwrap_err();
    assert!(matches!(error,
        Error::ModelHttp { status: actual, .. } if actual == status
    ));
    assert!(!format!("{error:?}").contains("SENTINEL"));
    assert!(!serde_json::to_string(&error).unwrap().contains("SENTINEL"));
    assert_eq!(server.await.unwrap(), expected);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
