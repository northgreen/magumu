//! 真实发送前拒绝、内容保留回收、锁冲突与重定向可观测性。
use super::*;
use crate::{HttpModel, HttpModelSettings, Model, ModelRequest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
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
async fn required_unavailable_store_never_connects_to_real_http_listener() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let blocked = root.path().join("file");
            std::fs::write(&blocked, b"blocked").unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            install(
                &app,
                Settings {
                    mode: Mode::Required,
                    ..Default::default()
                },
                Some(blocked),
            )
            .await
            .unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let model = HttpModel::new(&HttpModelSettings {
                endpoint: format!(
                    "http://{}/chat",
                    listener.local_addr().unwrap()
                ),
                name: "local".into(),
                model: "local".into(),
                api_key_env: None,
                api_key: None,
                timeouts: crate::ModelTimeouts::default(),
            })
            .unwrap()
            .with_network_audit(Client::new(app.clone()));
            let (tx, _rx) = tokio::sync::mpsc::channel(8);
            assert_eq!(
                model
                    .generate(request(), tx, CancellationToken::new())
                    .await,
                Err(Error::NetworkAuditBeforeSend)
            );
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(40),
                    listener.accept()
                )
                .await
                .is_err()
            );
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn redirect_is_one_rejected_attempt_without_unrecorded_followup_http() {
    tokio::task::LocalSet::new().run_until(async {
        let app = Application::new();
        app.start().await.unwrap();
        ensure(&app).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0_u8; 8192];
            assert!(socket.read(&mut bytes).await.unwrap() > 0);
            socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /secret-target\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await.unwrap();
            drop(socket);
            assert!(tokio::time::timeout(std::time::Duration::from_millis(60),
                listener.accept()).await.is_err());
        });
        let model = HttpModel::new(&HttpModelSettings { endpoint,
            name: "local".into(), model: "local".into(), api_key_env: None,
            api_key: None,
            timeouts: crate::ModelTimeouts::default(),
        }).unwrap().with_network_audit(Client::new(app.clone()));
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(matches!(model.generate(request(), tx, CancellationToken::new()).await,
            Err(Error::ModelHttp { status: 307, .. })));
        server.await.unwrap();
        let page = Client::new(app.clone()).page(0, 100).await.unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].outcome, Some(Outcome::HttpRejected));
        app.shutdown().await.unwrap();
    }).await;
}
#[test]
fn content_reopens_and_expires_with_its_owner_and_lock_conflict_is_explicit() {
    let root = tempfile::tempdir().unwrap();
    let settings = Settings {
        capture: CaptureSettings {
            enabled: true,
            mode: CaptureMode::Body,
            purposes: vec![Purpose::OAuth],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut store =
        store::Store::open(settings.clone(), Some(root.path().into()));
    let start = || Start {
        purpose: Purpose::OAuth,
        route: "https".into(),
        correlation: Correlation::default(),
        sent_bytes: None,
    };
    let id = store.begin(start()).unwrap();
    store
        .capture(
            id,
            Direction::Response,
            br#"{"access_token":"PRIVATE","scope":"ordinary"}"#,
        )
        .unwrap();
    store
        .finish(id, Outcome::Completed, Progress::default())
        .unwrap();
    let mut conflict =
        store::Store::open(settings.clone(), Some(root.path().into()));
    assert_eq!(conflict.begin(start()), Err(Failure::Storage));
    drop(conflict);
    drop(store);
    let mut reopened = store::Store::open(settings, Some(root.path().into()));
    let page = reopened.body(id, 0).unwrap();
    let json = page.part.unwrap().json;
    assert!(json.contains("ordinary"));
    assert!(!json.contains("PRIVATE"));
    let metadata = root.path().join(format!("{id}.json"));
    let mut record: Record =
        serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
    record.finished_ms = Some(1);
    std::fs::write(&metadata, serde_json::to_vec(&record).unwrap()).unwrap();
    drop(reopened);
    let mut expired =
        store::Store::open(Settings::default(), Some(root.path().into()));
    assert!(expired.page(0, 100).unwrap().records.is_empty());
    assert!(!root.path().join("bodies").join(id.to_string()).exists());
}
