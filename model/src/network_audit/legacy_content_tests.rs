use super::*;
use crate::{HttpModel, HttpModelSettings, Model, ModelRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
fn settings() -> Settings {
    Settings {
        capture: CaptureSettings {
            enabled: true,
            purposes: vec![Purpose::Chat, Purpose::OAuth],
            ..Default::default()
        },
        ..Default::default()
    }
}
#[test]
fn structural_projection_hides_credentials_urls_images_opaque_and_dynamic_keys()
{
    let input = serde_json::json!({
        "Authorization": "Bearer SENTINEL_AUTH", "Cookie": "SENTINEL_COOKIE",
        "code": "SENTINEL_CODE", "access_token": "SENTINEL_ACCESS",
        "refresh_token": "SENTINEL_REFRESH", "id_token": "SENTINEL_ID",
        "content": "https://user:password@host/path?access_token=SENTINEL_URL",
        "image_url": {"url": "data:image/png;base64,SENTINEL_IMAGE"},
        "encrypted_content": "SENTINEL_OPAQUE",
        "SENTINEL_KEY": 42,
        "usage": {"input_tokens": 17},
    });
    let projected =
        content::project(&serde_json::to_vec(&input).unwrap()).unwrap();
    assert!(!projected.contains("SENTINEL"));
    assert!(!projected.contains("password"));
    assert!(projected.contains("17"));
    assert!(projected.contains("[REDACTED]"));
    for raw in [
        b"{\"access_token\":\"half".as_slice(),
        b"data: secret\n\n",
        b"not JSON",
        b"{\"content\":\"broken\xff\"}",
    ] {
        assert!(content::project(raw).is_err());
    }
}
#[tokio::test(flavor = "current_thread")]
async fn real_sse_cross_chunk_secrets_are_projected_after_complete_json_and_export_is_private()
 {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        application.start().await.unwrap();
        install(&application, settings(), Some(root.path().join("audit"))).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
        let server = tokio::task::spawn_local(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut input = vec![0; 8192];
            assert!(stream.read(&mut input).await.unwrap() > 0);
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"SENTINEL_TEXT\",",
                "\"access_token\":\"SENTINEL_ACCESS\"}}]}\n\n",
                "data: [DONE]\n\n");
            let header = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(header.as_bytes()).await.unwrap();
            let split = body.find("SENTINEL_ACCESS").unwrap() + 5;
            stream.write_all(&body.as_bytes()[..split]).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            stream.write_all(&body.as_bytes()[split..]).await.unwrap();
        });
        let audit = Client::new(application.clone());
        let model = HttpModel::new(&HttpModelSettings { endpoint,
            name: "local".into(), model: "local".into(), api_key_env: None,
            api_key: None,
            timeouts: crate::ModelTimeouts::default() }).unwrap()
            .with_network_audit(audit.clone());
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        model.generate(ModelRequest { audit: None, thinking: None, cache_key: None,
            messages: vec![], tools: vec![], output_limit: None }, tx,
            CancellationToken::new()).await.unwrap();
        assert!(matches!(rx.recv().await, Some(crate::ModelEvent::Text(text))
            if text == "SENTINEL_TEXT"));
        server.await.unwrap();
        let record = audit.record(1).await.unwrap();
        assert_eq!(record.body_parts, 2);
        assert!(!record.content_gap);
        let page = audit.body(1, 1).await.unwrap();
        assert!(!page.part.unwrap().json.contains("SENTINEL"));
        let destination = root.path().join("export.jsonl");
        audit.export(1, &destination).await.unwrap();
        let exported = std::fs::read_to_string(&destination).unwrap();
        assert!(!exported.contains("SENTINEL"));
        assert_eq!(exported.lines().count(), 3);
        assert!(audit.export(1, &destination).await.is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&destination).unwrap()
                .permissions().mode() & 0o777, 0o600);
        }
        application.shutdown().await.unwrap();
        assert_eq!(application.executor().live_endpoints(), 0);
    }).await;
}
#[tokio::test(flavor = "current_thread")]
async fn unknown_bad_frames_and_capture_overflow_leave_only_detectable_gaps() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let application = Application::new();
            application.start().await.unwrap();
            let mut settings = settings();
            settings.capture.max_bytes = 1;
            install(&application, settings, Some(root.path().join("audit")))
                .await
                .unwrap();
            let audit = Client::new(application.clone());
            audit
                .observe(
                    Purpose::OAuth,
                    "https://user:SECRET_USERINFO@host/token?code=SECRET_QUERY",
                    |meter| async move {
                        meter
                            .json(
                                Direction::Response,
                                b"{\"access_token\":\"SECRET_HALF",
                            )
                            .await;
                        meter
                            .json(
                                Direction::Response,
                                b"{\"content\":\"SECRET_COMPLETE\"}",
                            )
                            .await;
                        Ok(())
                    },
                )
                .await
                .unwrap();
            let record = audit.record(1).await.unwrap();
            assert!(record.content_gap);
            assert!(record.gap);
            assert_eq!(record.body_parts, 0);
            assert!(audit.page(0, 10).await.unwrap().gaps >= 2);
            assert!(!root.path().join("audit/bodies").exists());
            let metadata =
                std::fs::read_to_string(root.path().join("audit/1.json"))
                    .unwrap();
            assert!(!metadata.contains("SECRET"));
            application.shutdown().await.unwrap();
        })
        .await;
}
