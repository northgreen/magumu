//! 可靠性门禁：真实传输取消/超时、后端背压、权限和ENOSPC。
use super::*;
use crate::{HttpModel, HttpModelSettings, Model, ModelRequest};
use std::sync::atomic::Ordering;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
fn start() -> Start {
    Start {
        purpose: Purpose::Chat,
        route: "http".into(),
        correlation: Correlation::default(),
        sent_bytes: None,
    }
}
#[tokio::test(flavor = "current_thread")]
async fn bounded_admission_reports_all_rejections_and_drains_accepted_records()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let store =
                Shared::new(store::Store::open(Settings::default(), None));
            let held =
                store.slots.clone().acquire_many_owned(32).await.unwrap();
            let service = std::rc::Rc::new(NetworkAudit {
                store,
                mode: Mode::BestEffort,
                admission: Arc::new(tokio::sync::Semaphore::new(32)),
                rejected: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            });
            let mut tasks = Vec::new();
            for _ in 0..100 {
                let service = service.clone();
                tasks.push(tokio::task::spawn_local(async move {
                    service.begin_record(start()).await
                }));
            }
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while service.rejected.load(Ordering::Relaxed) < 68 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(service.admission.available_permits(), 0);
            drop(held);
            let mut accepted = Vec::new();
            for task in tasks {
                if let Ok(id) = task.await.unwrap() {
                    accepted.push(id);
                }
            }
            assert_eq!(accepted.len(), 32);
            for id in accepted {
                service
                    .finish(id, Outcome::Completed, Progress::default())
                    .await
                    .unwrap()
                    .unwrap();
            }
            let page = service.page(0, 100).await.unwrap().unwrap();
            assert_eq!(page.gaps, 68);
            assert_eq!(page.records.len(), 32);
            assert!(
                page.records
                    .iter()
                    .all(|r| r.outcome == Some(Outcome::Completed))
            );
        })
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn real_http_timeout_and_cancel_preserve_terminal_phase_and_close_socket()
{
    tokio::task::LocalSet::new().run_until(async {
        for cancel_request in [false, true] {
            let app = Application::new();
            app.start().await.unwrap();
            ensure(&app).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
            let cancel = CancellationToken::new();
            let signal = cancel.clone();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0_u8; 8192];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 10000\r\n\r\ndata: {\"choices\":")
                    .await.unwrap();
                if cancel_request {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    signal.cancel();
                }
                let mut end = [0_u8; 1];
                assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(2),
                    socket.read(&mut end)).await.unwrap().unwrap(), 0);
                assert!(tokio::time::timeout(std::time::Duration::from_millis(30),
                    listener.accept()).await.is_err());
            });
            let timeouts = crate::ModelTimeouts {
                read_idle_ms: Some(if cancel_request { 1000 } else { 20 }),
                ..Default::default()
            };
            let model = HttpModel::new(&HttpModelSettings { endpoint,
                name: "local".into(), model: "local".into(), api_key_env: None,
                api_key: None,
                timeouts }).unwrap().with_network_audit(Client::new(app.clone()));
            let (tx, _rx) = tokio::sync::mpsc::channel(16);
            let result = model.generate(ModelRequest { audit: None, thinking: None,
                cache_key: None, messages: vec![], tools: vec![], output_limit: None },
                tx, cancel).await;
            if cancel_request { assert_eq!(result, Err(Error::Cancelled)); }
            else { assert!(matches!(result, Err(Error::ModelTimeout { .. }))); }
            server.await.unwrap();
            let record = Client::new(app.clone()).record(1).await.unwrap();
            assert_eq!(record.outcome, Some(if cancel_request {
                Outcome::Cancelled } else { Outcome::Timeout }));
            assert_eq!(record.progress.phase, "response_body");
            assert!(record.progress.send_invoked);
            assert!(record.progress.sent_bytes.unwrap() > 0);
        assert!(record.progress.received_bytes.is_some_and(|bytes| bytes > 0));
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    }).await;
}
#[cfg(target_os = "linux")]
#[test]
fn real_enospc_on_shared_writer_marks_gap_and_recovers_pending_disk_record() {
    use std::io::Write;
    let mut full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    assert_eq!(full.write(b"test").unwrap_err().raw_os_error(), Some(28));
    let root = tempfile::tempdir().unwrap();
    let mut store =
        store::Store::open(Settings::default(), Some(root.path().into()));
    let id = store.begin(start()).unwrap();
    store.fail_full = true;
    assert_eq!(
        store.finish(id, Outcome::Completed, Progress::default()),
        Err(Failure::Storage)
    );
    let record = store.record(id).unwrap();
    assert!(record.gap);
    assert_eq!(store.page(0, 10).unwrap().gaps, 1);
    drop(store);
    let mut recovered =
        store::Store::open(Settings::default(), Some(root.path().into()));
    let record = recovered.record(id).unwrap();
    assert_eq!(record.outcome, Some(Outcome::Interrupted));
    assert!(record.gap);
}
#[cfg(unix)]
#[test]
fn actual_directory_permission_denial_rejects_begin_without_record() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let mut store =
        store::Store::open(Settings::default(), Some(root.path().into()));
    std::fs::set_permissions(
        root.path(),
        std::fs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let result = store.begin(start());
    std::fs::set_permissions(
        root.path(),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert_eq!(result, Err(Failure::Storage));
    assert!(store.page(0, 10).unwrap().records.is_empty());
}
