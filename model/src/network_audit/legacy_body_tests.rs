use super::*;
use crate::{HttpModel, HttpModelSettings, Model, ModelRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

#[test]
fn oauth_nested_json_and_url_credentials_are_redacted_but_normal_body_remains()
{
    let raw = serde_json::json!({
        "access_token": "OAUTH_ACCESS", "refresh_token": "OAUTH_REFRESH",
        "code": "OAUTH_CODE", "client_secret": "CLIENT_SECRET",
        "token_type": "Bearer", "expires_in": 300,
        "scope": "ordinary scope",
        "description": "ordinary body https://user:PASS@host/token?access_token=URL_TOKEN&safe=ordinary#fragment",
        "nested": "{\"access_token\":\"NESTED_TOKEN\",\"ordinary\":\"visible\"}",
        "echo": "OAUTH_ACCESS OAUTH_REFRESH OAUTH_CODE CLIENT_SECRET",
        "unknown_token": "UNKNOWN_TOKEN",
        "image": "IMAGE_BYTES", "opaque": "OPAQUE_BYTES",
    });
    let body = content::project_body(
        &serde_json::to_vec(&raw).unwrap(),
        Purpose::OAuth,
        &[],
    )
    .unwrap();
    for secret in [
        "OAUTH_ACCESS",
        "OAUTH_REFRESH",
        "OAUTH_CODE",
        "CLIENT_SECRET",
        "NESTED_TOKEN",
        "URL_TOKEN",
        "UNKNOWN_TOKEN",
        "IMAGE_BYTES",
        "OPAQUE_BYTES",
        "user:PASS",
    ] {
        assert!(!body.contains(secret), "leaked sentinel");
    }
    for ordinary in [
        "ordinary scope",
        "ordinary body",
        "safe=ordinary",
        "visible",
    ] {
        assert!(body.contains(ordinary));
    }
    assert!(
        content::project_body(
            b"{\"unrecognized\":\"secret\"}",
            Purpose::OAuth,
            &[]
        )
        .is_err()
    );
    assert!(
        content::project_body(
            br#"{"access_token":"one","access_token":"two"}"#,
            Purpose::OAuth,
            &[]
        )
        .is_err()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_body_mode_preserves_normal_text_and_complete_tool_arguments()
{
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let app = Application::new();
        app.start().await.unwrap();
        let config = Settings { capture: CaptureSettings {
            enabled: true, mode: CaptureMode::Body, purposes: vec![Purpose::Chat],
            ..Default::default() }, ..Default::default() };
        let secrets = std::sync::Arc::new(std::sync::RwLock::new(vec![
            "REGISTERED_SECRET".to_owned()]));
        install_with_secrets(&app, config, Some(root.path().join("audit")), secrets)
            .await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
        let server = tokio::task::spawn_local(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 8192];
            let count = stream.read(&mut request).await.unwrap();
            assert!(String::from_utf8_lossy(&request[..count]).contains("ordinary request"));
            let frames = [
                serde_json::json!({"choices":[{"delta":{
                    "content":"ordinary assistant REGISTERED_",
                    "tool_calls":[{"index":0,"id":"call-1","function":{
                        "name":"demo","arguments":"{\"ordinary\":\"visible tool argument\",\"password\":\"SECRET_"}}]
                }}]}),
                serde_json::json!({"choices":[{"delta":{
                    "content":"SECRET tail",
                    "tool_calls":[{"index":0,"function":{"arguments":"PASSWORD\"}"}}]
                },"finish_reason":"tool_calls"}]}),
            ];
            let body = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", frames[0], frames[1]);
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
            stream.write_all(reply.as_bytes()).await.unwrap();
        });
        let audit = Client::new(app.clone());
        let model = HttpModel::new(&HttpModelSettings { endpoint,
            name: "local".into(), model: "ordinary-model".into(), api_key_env: None,
            api_key: None,
            timeouts: crate::ModelTimeouts::default() }).unwrap()
            .with_network_audit(audit.clone());
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let request = ModelRequest { audit: None, thinking: None, cache_key: None,
            messages: vec![crate::Message::text("user", concat!(
                "ordinary request REGISTERED_SECRET ",
                "https://user:URL_PASSWORD@host/path?access_token=QUERY_SECRET ",
                "Authorization: Bearer AUTH_SECRET\nCookie: COOKIE_SECRET"))],
            tools: vec![], output_limit: None };
        model.generate(request, tx, CancellationToken::new()).await.unwrap();
        let mut saw_call = false;
        while let Some(event) = rx.recv().await {
            if let crate::ModelEvent::Call(call) = event {
                assert_eq!(call.arguments["ordinary"], "visible tool argument");
                assert_eq!(call.arguments["password"], "SECRET_PASSWORD");
                saw_call = true;
            }
        }
        assert!(saw_call);
        server.await.unwrap();
        let record = audit.record(1).await.unwrap();
        assert!(!record.content_gap);
        assert_eq!(record.body_parts, 2);
        let path = root.path().join("body.jsonl");
        audit.export(1, &path).await.unwrap();
        let body = std::fs::read_to_string(path).unwrap();
        for ordinary in ["ordinary request", "ordinary assistant", "visible tool argument", "ordinary-model", "assistant", "user"] {
            assert!(body.contains(ordinary), "missing ordinary body: {ordinary}");
        }
        for secret in ["REGISTERED_SECRET", "SECRET_PASSWORD", "URL_PASSWORD", "QUERY_SECRET", "AUTH_SECRET", "COOKIE_SECRET"] {
            assert!(!body.contains(secret), "leaked credential sentinel");
        }
        app.shutdown().await.unwrap();
    }).await;
}
