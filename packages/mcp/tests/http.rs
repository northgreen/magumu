//! 独立Python HTTP对端验证两种生命周期、session头、DELETE和副作用边界。
use magumu_mcp::{Error, HttpSettings, Lifecycle, Session};
use rmcp::model::CallToolRequestParams;
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio_util::sync::CancellationToken;

struct Fixture {
    root: tempfile::TempDir,
    child: tokio::process::Child,
    settings: HttpSettings,
}
impl Fixture {
    async fn start(lifecycle: Lifecycle) -> Self {
        let root = tempfile::tempdir().unwrap();
        let environment = if std::env::var("USER").is_ok() {
            "USER"
        } else {
            "USERNAME"
        };
        let expected = std::env::var(environment).unwrap();
        let child = tokio::process::Command::new("python3")
            .arg("-B")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/http_server.py"),
            )
            .arg(root.path())
            .arg(expected)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        wait(root.path().join("address")).await;
        let port =
            std::fs::read_to_string(root.path().join("address")).unwrap();
        let settings = HttpSettings {
            endpoint: format!("http://127.0.0.1:{port}/mcp"),
            allow_private: true,
            bearer_env: Some(environment.into()),
            lifecycle,
            startup_ms: 3000,
        };
        Self {
            root,
            child,
            settings,
        }
    }
    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.path().join("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    async fn stop(mut self) {
        self.child.kill().await.unwrap();
    }
}
async fn wait(path: std::path::PathBuf) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
async fn roundtrip(lifecycle: Lifecycle, initialized: bool) {
    let fixture = Fixture::start(lifecycle).await;
    let cancel = CancellationToken::new();
    let session = Session::connect_http(&fixture.settings, &cancel)
        .await
        .unwrap();
    assert_eq!(session.tools(&cancel).await.unwrap().tools.len(), 1);
    let result = session
        .call(CallToolRequestParams::new("echo"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["content"][0]["text"],
        "HTTP真实结果"
    );
    session.close().await.unwrap();
    let records = fixture.records();
    assert!(records.iter().all(|record| record["authorized"] == true));
    let tools = records
        .iter()
        .find(|record| record["method"] == "tools/list")
        .unwrap();
    if initialized {
        assert_eq!(tools["session"], "fixture-session-2026");
        assert!(records.iter().any(|record| record["method"] == "DELETE"
            && record["session"] == "fixture-session-2026"));
    } else {
        assert!(
            records
                .iter()
                .any(|record| record["method"] == "server/discover")
        );
        assert_eq!(tools["version"], "2026-07-28");
    }
    fixture.stop().await;
}
#[tokio::test]
async fn initialize_http_carries_bearer_session_headers_and_delete() {
    roundtrip(Lifecycle::Initialize, true).await;
}
#[tokio::test]
async fn discover_http_is_an_independent_lifecycle() {
    roundtrip(Lifecycle::Discover, false).await;
}
#[tokio::test]
async fn expired_session_does_not_reinitialize_or_replay_tool() {
    let fixture = Fixture::start(Lifecycle::Initialize).await;
    let cancel = CancellationToken::new();
    let session = Session::connect_http(&fixture.settings, &cancel)
        .await
        .unwrap();
    assert!(
        session
            .call(CallToolRequestParams::new("expire"), &cancel)
            .await
            .is_err()
    );
    session.close().await.unwrap();
    let records = fixture.records();
    for method in ["initialize", "tools/call"] {
        assert_eq!(
            records
                .iter()
                .filter(|record| record["method"] == method)
                .count(),
            1
        );
    }
    fixture.stop().await;
}
#[tokio::test]
async fn cancelling_http_tool_notifies_peer_without_replay() {
    let fixture = Fixture::start(Lifecycle::Initialize).await;
    let cancel = CancellationToken::new();
    let session = Session::connect_http(&fixture.settings, &cancel)
        .await
        .unwrap();
    let trigger = async {
        wait(fixture.root.path().join("started")).await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(
        session.call(CallToolRequestParams::new("hang"), &cancel),
        trigger
    );
    assert!(matches!(result, Err(Error::Cancelled)));
    wait(fixture.root.path().join("cancelled")).await;
    session.close().await.unwrap();
    assert_eq!(
        fixture
            .records()
            .iter()
            .filter(|record| record["method"] == "tools/call")
            .count(),
        1
    );
    fixture.stop().await;
}
#[tokio::test]
async fn credentials_and_endpoint_policy_fail_before_http() {
    let mut fixture = Fixture::start(Lifecycle::Initialize).await;
    fixture.settings.bearer_env =
        Some("MAGUMU_MCP_MISSING_HTTP_BEARER_20261129".into());
    assert!(matches!(
        Session::connect_http(&fixture.settings, &CancellationToken::new())
            .await,
        Err(Error::MissingEnvironment(_))
    ));
    fixture.settings.bearer_env = None;
    fixture.settings.allow_private = false;
    assert!(matches!(
        Session::connect_http(&fixture.settings, &CancellationToken::new())
            .await,
        Err(Error::InvalidSettings)
    ));
    assert!(fixture.records().is_empty());
    for endpoint in [
        "http://user:secret@localhost/mcp",
        "http://localhost/mcp?token=secret",
        "file:///tmp/server",
    ] {
        fixture.settings.endpoint = endpoint.into();
        assert!(magumu_mcp::http::endpoint(&fixture.settings).is_err());
    }
    fixture.stop().await;
}

#[tokio::test]
async fn actual_sdk_http_methods_each_have_a_reliable_audit_record() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = Fixture::start(Lifecycle::Initialize).await;
            let app = magumu_run_controller::Application::new();
            app.start().await.unwrap();
            magumu_run_controller::network_audit::install(
                &app,
                magumu_run_controller::network_audit::Settings::default(),
                None,
            )
            .await
            .unwrap();
            let (port, worker) = magumu_mcp::audit::Port::install(app.clone());
            let inner =
                magumu_mcp::http::client(&fixture.settings).await.unwrap();
            let session = Session::connect_http_with_client(
                &fixture.settings,
                magumu_mcp::audit_client::Audited { inner, port },
                &CancellationToken::new(),
                std::sync::Arc::new(tokio::sync::Notify::new()),
            )
            .await
            .unwrap();
            session.tools(&CancellationToken::new()).await.unwrap();
            session
                .call(
                    CallToolRequestParams::new("echo"),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            session.close().await.unwrap();
            worker.close().await.unwrap();
            let audit =
                magumu_run_controller::network_audit::Client::new(app.clone())
                    .page(0, 100)
                    .await
                    .unwrap();
            assert_eq!(audit.records.len(), fixture.records().len());
            assert!(
                audit
                    .records
                    .iter()
                    .all(|record| record.finished_ms.is_some())
            );
            assert!(audit.records.iter().all(|record| record.start.purpose
                == magumu_run_controller::network_audit::Purpose::Mcp));
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
            fixture.stop().await;
        })
        .await;
}

async fn audited_sse_case(mode: &str) {
    use magumu_run_controller::network_audit::{self, Outcome};
    let fixture = Fixture::start(Lifecycle::Initialize).await;
    let app = magumu_run_controller::Application::new();
    app.start().await.unwrap();
    network_audit::install(&app, network_audit::Settings::default(), None)
        .await
        .unwrap();
    let (port, worker) = magumu_mcp::audit::Port::install(app.clone());
    let inner = magumu_mcp::http::client(&fixture.settings).await.unwrap();
    let cancel = CancellationToken::new();
    let session = Session::connect_http_with_client(
        &fixture.settings,
        magumu_mcp::audit_client::Audited { inner, port },
        &cancel,
        std::sync::Arc::new(tokio::sync::Notify::new()),
    )
    .await
    .unwrap();
    let operation = async {
        if mode == "ok" {
            let result = session
                .call(CallToolRequestParams::new("sse-ok"), &cancel)
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap()["content"][0]["text"],
                "SSE_COMPLETE"
            );
        } else if mode == "interrupt" {
            assert!(
                session
                    .call(CallToolRequestParams::new("interrupt"), &cancel)
                    .await
                    .is_err()
            );
        } else {
            let trigger = async {
                wait(fixture.root.path().join("started")).await;
                cancel.cancel();
            };
            let (result, ()) = tokio::join!(
                session.call(CallToolRequestParams::new("hang"), &cancel),
                trigger
            );
            assert!(matches!(result, Err(Error::Cancelled)));
            wait(fixture.root.path().join("cancelled")).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), operation)
        .await
        .unwrap();
    session.close().await.unwrap();
    worker.close().await.unwrap();
    let records = network_audit::Client::new(app.clone())
        .page(0, 100)
        .await
        .unwrap()
        .records;
    let expected = if mode == "ok" {
        Outcome::Completed
    } else if mode == "interrupt" {
        Outcome::Transport
    } else {
        Outcome::Cancelled
    };
    assert!(
        records
            .iter()
            .any(|record| record.outcome == Some(expected))
    );
    assert!(records.iter().all(|record| record.finished_ms.is_some()));
    if mode == "ok" {
        assert!(records.iter().all(|record| !matches!(
            record.outcome,
            Some(Outcome::Transport | Outcome::Cancelled)
        )));
    }
    for record in &records {
        assert_eq!(record.start.sent_bytes, None);
        assert_eq!(record.progress.sent_bytes, None);
        assert_eq!(record.progress.received_bytes, None);
        assert_eq!(record.progress.chunks, None);
        let json = serde_json::to_value(record).unwrap();
        assert!(json["progress"]["received_bytes"].is_null());
        assert!(json["progress"]["chunks"].is_null());
    }
    assert_eq!(
        fixture
            .records()
            .iter()
            .filter(|record| record["method"] == "tools/call")
            .count(),
        1
    );
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    fixture.stop().await;
}
#[tokio::test]
async fn interrupted_sse_has_transport_terminal_and_unknown_raw_counts() {
    tokio::task::LocalSet::new()
        .run_until(audited_sse_case("interrupt"))
        .await;
}
#[tokio::test]
async fn cancelled_sse_has_cancelled_terminal_and_unknown_raw_counts() {
    tokio::task::LocalSet::new()
        .run_until(audited_sse_case("cancel"))
        .await;
}

#[tokio::test]
async fn complete_sse_response_is_completed_instead_of_drop_cancellation() {
    tokio::task::LocalSet::new()
        .run_until(audited_sse_case("ok"))
        .await;
}
