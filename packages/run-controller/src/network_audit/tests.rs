use super::*;
use crate::test_model_support::HttpModel;
use crate::{HttpModelSettings, Model, ModelEvent, ModelRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

async fn page(application: &Application) -> Page {
    let scope = application
        .scope("audit.inspect", vec![INTERFACE.into()])
        .await
        .unwrap();
    let object = scope.require(INTERFACE).await.unwrap();
    let client = NetworkAuditClient::new(object, scope.context()).unwrap();
    let page = client.page(0, 100).await.unwrap().unwrap();
    scope.close().await.unwrap();
    page
}
fn request() -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![],
        tools: vec![],
        output_limit: None,
    }
}
#[tokio::test(flavor = "current_thread")]
async fn actual_chat_http_matches_one_complete_audit_record() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        application.start().await.unwrap();
        install(&application, Settings { mode: Mode::Required,
            ..Settings::default() }, Some(root.path().join("audit")))
            .await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await.unwrap();
        let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
        let server = tokio::task::spawn_local(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0_u8; 8192];
            let count = stream.read(&mut bytes).await.unwrap();
            let sent = std::str::from_utf8(&bytes[..count]).unwrap();
            assert!(sent.starts_with("POST /chat HTTP/1.1"));
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"SENTINEL_PRIVATE\"}}]}\n\n",
                "data: [DONE]\n\n");
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                body.len(), body);
            stream.write_all(reply.as_bytes()).await.unwrap();
            body.len() as u64
        });
        let model = HttpModel::new(&HttpModelSettings {
            endpoint, name: "local".into(), model: "local".into(),
            api_key_env: None, timeouts: crate::ModelTimeouts::default(),
            api_key: None,
        }).unwrap().with_application(application.clone());
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        model.generate(request(), tx, CancellationToken::new()).await.unwrap();
        let bytes = server.await.unwrap();
        assert!(matches!(rx.recv().await, Some(ModelEvent::Text(text))
            if text == "SENTINEL_PRIVATE"));
        let records = page(&application).await;
        assert_eq!(records.records.len(), 1);
        assert_eq!(records.gaps, 0);
        let record = &records.records[0];
        assert_eq!(record.outcome, Some(Outcome::Completed));
        assert_eq!(record.progress.status, Some(200));
            assert_eq!(record.progress.received_bytes, Some(bytes));
        let disk = std::fs::read(root.path().join("audit/1.json")).unwrap();
        assert!(!String::from_utf8(disk).unwrap().contains("SENTINEL"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(root.path().join("audit/1.json"))
                .unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(root.path().join("audit"))
                .unwrap().permissions().mode() & 0o777, 0o700);
        }
        application.shutdown().await.unwrap();
    }).await;
}
#[tokio::test(flavor = "current_thread")]
async fn required_storage_failure_rejects_before_future_and_best_effort_reports_gap()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in [Mode::Required, Mode::BestEffort] {
                let root = tempfile::tempdir().unwrap();
                let blocked = root.path().join("file");
                std::fs::write(&blocked, b"occupied").unwrap();
                let application = Application::new();
                application.start().await.unwrap();
                install(
                    &application,
                    Settings {
                        mode,
                        ..Settings::default()
                    },
                    Some(blocked),
                )
                .await
                .unwrap();
                let executed = std::rc::Rc::new(std::cell::Cell::new(false));
                let observed = executed.clone();
                let result = Client::new(application.clone())
                    .observe(
                        Purpose::OAuth,
                        "https://user:password@example.test/token?code=SECRET",
                        |_| async move {
                            observed.set(true);
                            Ok(())
                        },
                    )
                    .await;
                assert_eq!(executed.get(), mode == Mode::BestEffort);
                if mode == Mode::Required {
                    assert_eq!(result, Err(Error::NetworkAuditBeforeSend));
                } else {
                    assert_eq!(result, Ok(()));
                }
                assert!(page(&application).await.gaps > 0);
                application.shutdown().await.unwrap();
            }
        })
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn accepted_begin_is_finalized_when_scope_closes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            ensure(&application).await.unwrap();
            let scope = application
                .scope("abandoned", vec![INTERFACE.into()])
                .await
                .unwrap();
            let object = scope.require(INTERFACE).await.unwrap();
            let client =
                NetworkAuditClient::new(object, scope.context()).unwrap();
            client
                .begin(Start {
                    purpose: Purpose::Mcp,
                    route: "https".into(),
                    correlation: Correlation::default(),
                    sent_bytes: None,
                })
                .await
                .unwrap()
                .unwrap();
            scope.close().await.unwrap();
            let page = page(&application).await;
            assert_eq!(page.records[0].outcome, Some(Outcome::Interrupted));
            assert!(page.records[0].gap);
            application.shutdown().await.unwrap();
        })
        .await;
}
