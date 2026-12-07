use super::*;
use crate::projection::{PreparedInput as ModelRequest, StreamEvent as ModelEvent, StreamStop as StopReason};
#[tokio::test]
async fn provider_finish_reasons_are_normalized_and_preserve_raw_identity() {
    for (raw, reason) in [
        ("stop", StopReason::Stop), ("end", StopReason::Stop),
        ("length", StopReason::Length), ("tool_calls", StopReason::ToolUse),
        ("function_call", StopReason::ToolUse), ("content_filter", StopReason::ContentFilter),
        ("network_error", StopReason::Error), ("custom_provider_failure", StopReason::Error),
    ] {
        let mut parser = SseParser::default();
        let (tx, mut rx) = mpsc::channel(8);
        parser.frame(&json!({"choices":[{"delta":{},"finish_reason":raw}]}).to_string(), &tx).await.unwrap();
        let result = parser.finish(&tx).await;
        let ModelEvent::End(finish) = rx.recv().await.unwrap() else { panic!("missing end metadata") };
        assert_eq!(finish.reason, reason);
        assert_eq!(finish.raw_reason.as_deref(), Some(raw));
        assert_eq!(result.is_err(), finish.error().is_some());
    }
}
#[tokio::test]
async fn reflected_credentials_are_redacted_before_errors_leave_adapter() {
    tokio::task::LocalSet::new().run_until(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 8192];
            let _ = socket.read(&mut buffer).await.unwrap();
            let body = concat!(r#"{"error":{"code":"test-only-credential","message":"#, r#""Rejected Bearer test-only-credential"}}"#);
            socket.write_all(format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        });
        let model = HttpModel {
            audit: None, images: false, attachments: None, cache: Default::default(), provider: "test".into(),
            parameters: serde_json::json!({}), timeouts: Default::default(), client: reqwest::Client::new(),
            endpoint: format!("http://{address}"), model: "test".into(),
            key: crate::credentials::Credentials::new(None, Some(crate::credentials::CredentialSource::Literal("test-only-credential".into()))).unwrap(),
        };
        let (tx, _) = mpsc::channel(1);
        let error = model.generate(ModelRequest { audit: None, thinking: None, cache_key: None, messages: vec![], tools: vec![], output_limit: Some(1) }, tx, CancellationToken::new()).await.unwrap_err();
        let stored = serde_json::to_string(&error).unwrap();
        assert!(!stored.contains("test-only-credential"));
        assert!(stored.contains("[REDACTED]"));
        assert!(!format!("{error:?}").contains("credential"));
        assert!(!format!("{:?}", crate::RetryFailure::new(&error, false)).contains("credential"));
        assert!(matches!(error, Error::ModelHttp { code: None, .. }));
        server.await.unwrap();
    }).await;
}
