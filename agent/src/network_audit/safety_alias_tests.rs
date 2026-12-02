//! 凭据别名、任意JSON类型与跨转义/跨SSE帧的落盘安全负例。
use super::*;
use serde_json::{Value, json};

#[test]
fn nested_json_credentials_and_their_plaintext_echo_never_reach_disk() {
    let root = tempfile::tempdir().unwrap();
    let settings = Settings {
        capture: CaptureSettings {
            enabled: true,
            mode: CaptureMode::Body,
            purposes: vec![Purpose::Chat],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut store = store::Store::open(settings, Some(root.path().into()));
    let id = store
        .begin(Start {
            purpose: Purpose::Chat,
            route: "https".into(),
            correlation: Correlation::default(),
            sent_bytes: None,
        })
        .unwrap();
    let value = json!({"messages": [
        {"role": "assistant", "tool_calls": [{"function": {
            "arguments": "{\"password\":\"NESTED_SECRET_SENTINEL\"}"
        }}]},
        {"role": "tool", "content": "echo NESTED_SECRET_SENTINEL normal"}
    ]});
    store
        .capture(id, Direction::Request, &serde_json::to_vec(&value).unwrap())
        .unwrap();
    let part = store.body(id, 0).unwrap().part.unwrap();
    assert!(part.json.contains("echo"));
    assert!(part.json.contains("normal"));
    assert!(part.json.contains("[REDACTED]"));
    assert!(!part.json.contains("NESTED_SECRET_SENTINEL"));
    let disk = std::fs::read_to_string(root.path().join("bodies/1/0")).unwrap();
    assert!(!disk.contains("NESTED_SECRET_SENTINEL"));
}

#[test]
fn credential_discovery_budget_refuses_partial_secret_collection() {
    let mut secrets = Vec::new();
    let nodes = Value::Array(vec![Value::Null; 4097]);
    assert!(matches!(
        redaction::discover(&nodes, &mut secrets),
        Err(Failure::Capacity)
    ));

    let bytes = json!({"content": "x".repeat(262145)});
    assert!(matches!(
        redaction::discover(&bytes, &mut Vec::new()),
        Err(Failure::Capacity)
    ));
    let secret = json!({"password": "x".repeat(4097)});
    assert!(matches!(
        redaction::body(&secret, &[]),
        Err(Failure::Capacity)
    ));
}
#[test]
fn credential_aliases_are_normalized_and_every_value_type_is_redacted() {
    let aliases = [
        "Authorization",
        "AUTHORIZATION",
        "proxyAuthorization",
        "COOKIE",
        "setCookie",
        "apiKey",
        "API_KEY",
        "api-key",
        "Api_Key",
        "clientSecret",
        "CLIENT_SECRET",
        "client-secret",
        "accessToken",
        "ACCESS_TOKEN",
        "access-token",
        "refreshToken",
        "idToken",
        "password",
        "pass-word",
        "CODE",
        "encryptedContent",
        "reasoningContent",
        "imageUrl",
    ];
    let types = [
        Value::Null,
        json!(19937),
        json!(false),
        json!(["SECRET_ARRAY"]),
        json!({"type":"path", "value":"/private/SECRET_PATH"}),
        json!("SECRET_STRING"),
    ];
    for alias in aliases {
        for secret in &types {
            let input = json!({"access_token":"OAuth sentinel", "ordinary":"normal body",
                alias: secret});
            let output = content::project_body(
                &serde_json::to_vec(&input).unwrap(),
                Purpose::OAuth,
                &[],
            )
            .unwrap();
            let projected: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(projected[alias], "[REDACTED]", "alias={alias}");
            assert_eq!(projected["ordinary"], "normal body");
            for sentinel in
                ["19937", "SECRET_ARRAY", "SECRET_PATH", "SECRET_STRING"]
            {
                assert!(!output.contains(sentinel), "credential value leaked");
            }
        }
    }
}
#[test]
fn registered_secret_across_json_escapes_and_sse_fragments_never_reaches_disk()
{
    let root = tempfile::tempdir().unwrap();
    let secret = "ESCAPED_\n\"值";
    let settings = Settings {
        capture: CaptureSettings {
            enabled: true,
            mode: CaptureMode::Body,
            purposes: vec![Purpose::Chat],
            ..Default::default()
        },
        ..Default::default()
    };
    let secrets =
        std::sync::Arc::new(std::sync::RwLock::new(vec![secret.to_owned()]));
    let mut store = store::Store::open(settings, Some(root.path().into()))
        .with_secrets(secrets);
    let id = store
        .begin(Start {
            purpose: Purpose::Chat,
            route: "https".into(),
            correlation: Correlation::default(),
            sent_bytes: None,
        })
        .unwrap();
    // 转义由JSON协议解码，SSE delta再拼接；任何原始帧都不得写盘。
    let frames = vec![
        br#"{"choices":[{"delta":{"content":"ordinary before ESC\u0041PED_"}}]}"#.to_vec(),
        br#"{"choices":[{"delta":{"content":"\n\"\u503c ordinary after"}}]}"#.to_vec(),
    ];
    store.capture_stream(id, frames).unwrap();
    store
        .finish(id, Outcome::Completed, Progress::default())
        .unwrap();
    let part = store.body(id, 0).unwrap().part.unwrap();
    assert!(part.json.contains("ordinary before"));
    assert!(part.json.contains("ordinary after"));
    assert!(part.json.contains("[REDACTED]"));
    assert!(!part.json.contains("ESCAPED_"));
    assert!(!part.json.contains("值"));
    let bytes = std::fs::read(root.path().join("bodies/1/0")).unwrap();
    let disk = String::from_utf8(bytes).unwrap();
    assert!(!disk.contains("ESCAPED_"));
    assert!(!disk.contains("u503c"));
    assert!(!store.record(id).unwrap().content_gap);
}
