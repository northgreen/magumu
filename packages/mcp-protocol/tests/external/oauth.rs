//! 独立本地 OAuth 服务经 DLL 执行 PKCE、刷新和撤销。
use magumu_mcp_protocol::service::ManagementClient;
use magumu_run_controller::{ToolContext, Tools};
use std::{path::Path, time::Duration};
use tokio_util::sync::CancellationToken;
pub struct Peer {
    root: tempfile::TempDir,
    child: tokio::process::Child,
    base: String,
}
impl Peer {
    pub async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let child = tokio::process::Command::new("python3")
            .arg("-B")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .join("mcp/tests/fixtures/oauth_server.py"),
            )
            .arg(root.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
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
        Self { root, child, base }
    }
    pub fn settings(&self) -> serde_json::Value {
        serde_json::json!({
            "oauth":{"client_id":"public-test","scopes":["read"]},
            "connection":{"transport":"streamable_http","settings":{
                "endpoint":format!("{}/mcp", self.base),
                "allow_private":true,"lifecycle":"initialize","startup_ms":3000
            }}
        })
    }
    pub async fn exercise(
        &self,
        client: &ManagementClient,
        tools: &Tools,
        root: &Path,
    ) {
        let url = client.login("oauth".into()).await.unwrap().unwrap();
        let browser = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let response = browser.get(url).send().await.unwrap();
        let callback = response.headers()["location"].to_str().unwrap();
        assert_eq!(browser.get(callback).send().await.unwrap().status(), 200);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match client.authorize("oauth".into()).await.unwrap() {
                    Ok(()) => break,
                    Err(magumu_run_controller::Error::InvalidTransition(_)) => {
                        tokio::task::yield_now().await;
                    }
                    Err(error) => panic!("OAuth授权失败: {error:?}"),
                }
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert_eq!(
            client.open("oauth".into()).await.unwrap().unwrap().len(),
            1
        );
        let specs = client.approve("oauth".into()).await.unwrap().unwrap();
        assert_eq!(specs.len(), 1);
        let context = ToolContext {
            subject: magumu_run_controller::ExecutionSubject::Task(22),
            agent: 11,
            task: 22,
            run: 33,
            workspace: root.into(),
            cancel: CancellationToken::new(),
            progress: tokio::sync::mpsc::channel(16).0,
        };
        tools
            .execute(&specs[0], context, serde_json::json!({}))
            .await
            .unwrap();
        client.logout("oauth".into()).await.unwrap().unwrap();
        assert!(!tools.available(&specs[0]));
        let events =
            std::fs::read_to_string(self.root.path().join("events.jsonl"))
                .unwrap();
        let events = events
            .lines()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            events
                .iter()
                .filter(|event| event["event"] == "refresh")
                .count(),
            1
        );
        assert!(!root.join("oauth").read_dir().unwrap().any(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_some_and(|extension| extension == "json")
        }));
    }
    pub async fn stop(mut self) {
        self.child.kill().await.unwrap();
    }
}
