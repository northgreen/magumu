//! 独立AS验证官方PKCE、state、issuer、refresh互斥、取消及0600凭据。
use magumu_mcp::{
    Error, HttpSettings, Lifecycle, Session,
    oauth::{self, Pending},
};
use rmcp::model::CallToolRequestParams;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Fixture {
    root: tempfile::TempDir,
    child: tokio::process::Child,
    settings: HttpSettings,
}
impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let child = tokio::process::Command::new("python3")
            .arg("-B")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/oauth_server.py"),
            )
            .arg(root.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !root.path().join("address").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let base =
            std::fs::read_to_string(root.path().join("address")).unwrap();
        Self {
            root,
            child,
            settings: HttpSettings {
                endpoint: format!("{base}/mcp"),
                allow_private: true,
                bearer_env: None,
                lifecycle: Lifecycle::Initialize,
                startup_ms: 3000,
            },
        }
    }
    async fn pending(&self) -> Pending {
        Pending::begin(
            &self.settings,
            &oauth::Settings {
                client_id: Some("public-test".into()),
                scopes: vec!["read".into()],
            },
            self.root.path().join("credentials"),
            "local-test",
            &CancellationToken::new(),
            Arc::new(oauth::network::Network {
                allow_private: true,
                audit: None,
            }),
        )
        .await
        .unwrap()
    }
    fn events(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.root.path().join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    async fn stop(mut self) {
        self.child.kill().await.unwrap();
    }
}
fn browser() -> reqwest013::Client {
    reqwest013::Client::builder()
        .no_proxy()
        .redirect(reqwest013::redirect::Policy::none())
        .build()
        .unwrap()
}
fn redirect(pending: &Pending) -> reqwest013::Url {
    let url = reqwest013::Url::parse(pending.authorization_url()).unwrap();
    reqwest013::Url::parse(
        &url.query_pairs()
            .find(|(key, _)| key == "redirect_uri")
            .unwrap()
            .1,
    )
    .unwrap()
}
#[tokio::test]
async fn real_pkce_exchange_refresh_and_authenticated_mcp_never_replays_401() {
    let fixture = Fixture::start().await;
    let pending = fixture.pending().await;
    let response = browser()
        .get(pending.authorization_url())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 303);
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    let callback = async {
        assert_eq!(browser().get(location).send().await.unwrap().status(), 200);
    };
    let cancel = CancellationToken::new();
    let (authorized, ()) = tokio::join!(pending.finish(&cancel), callback);
    let authorized = authorized.unwrap();
    assert_eq!(authorized.token().await.unwrap(), "ACCESS_SENTINEL_ONE");
    let root = fixture.root.path().join("credentials");
    for entry in std::fs::read_dir(&root).unwrap() {
        let metadata = entry.unwrap().metadata().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let (left, right) = tokio::join!(authorized.token(), authorized.token());
    assert_eq!(left.unwrap(), "ACCESS_SENTINEL_TWO");
    assert_eq!(right.unwrap(), "ACCESS_SENTINEL_TWO");
    assert_eq!(
        fixture
            .events()
            .iter()
            .filter(|event| event["event"] == "refresh")
            .count(),
        1
    );
    let transport = oauth::transport::Transport {
        inner: magumu_mcp::http::client(&fixture.settings).await.unwrap(),
        authorization: authorized.clone(),
    };
    let session = Session::connect_http_with_client(
        &fixture.settings,
        transport,
        &cancel,
        Arc::new(tokio::sync::Notify::new()),
    )
    .await
    .unwrap();
    let result = session
        .call(CallToolRequestParams::new("echo"), &cancel)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(result).unwrap()["content"][0]["text"],
        "OAuth真实调用"
    );
    assert!(
        session
            .call(CallToolRequestParams::new("reject"), &cancel)
            .await
            .is_err()
    );
    session.close().await.unwrap();
    assert_eq!(
        fixture
            .events()
            .iter()
            .filter(|event| event["event"] == "mcp"
                && event["method"] == "tools/call")
            .count(),
        2
    );
    authorized.logout().await.unwrap();
    assert!(matches!(authorized.token().await, Err(Error::Cancelled)));
    assert!(!std::fs::read_dir(root).unwrap().any(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|value| value == "json")
    }));
    let events =
        std::fs::read_to_string(fixture.root.path().join("events.jsonl"))
            .unwrap();
    for secret in ["local-code-once", "ACCESS_SENTINEL", "REFRESH_SENTINEL"] {
        assert!(!events.contains(secret));
    }
    fixture.stop().await;
}
#[tokio::test]
async fn wrong_state_is_rejected_before_code_exchange() {
    let fixture = Fixture::start().await;
    let pending = fixture.pending().await;
    let mut url = redirect(&pending);
    url.query_pairs_mut()
        .append_pair("code", "must-not-exchange")
        .append_pair("state", "invalid-state");
    let request = async {
        assert_eq!(browser().get(url).send().await.unwrap().status(), 400);
    };
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(pending.finish(&cancel), request);
    assert!(matches!(result, Err(Error::Callback)));
    assert!(
        !fixture
            .events()
            .iter()
            .any(|event| event["event"] == "code")
    );
    fixture.stop().await;
}
#[tokio::test]
async fn cancel_releases_loopback_listener_and_never_exchanges_code() {
    let fixture = Fixture::start().await;
    let pending = fixture.pending().await;
    let url = redirect(&pending);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        pending.finish(&cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(
        tokio::net::TcpStream::connect((
            url.host_str().unwrap(),
            url.port().unwrap()
        ))
        .await
        .is_err()
    );
    assert!(
        !fixture
            .events()
            .iter()
            .any(|event| event["event"] == "code")
    );
    fixture.stop().await;
}
#[cfg(unix)]
#[test]
fn broad_permission_or_symlink_store_is_rejected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let broad = root.path().join("broad");
    std::fs::create_dir(&broad).unwrap();
    std::fs::set_permissions(&broad, std::fs::Permissions::from_mode(0o755))
        .unwrap();
    assert!(oauth::store::FileStore::new(broad.clone(), "test").is_err());
    let link: PathBuf = root.path().join("link");
    symlink(broad, &link).unwrap();
    assert!(oauth::store::FileStore::new(link, "test").is_err());
}
