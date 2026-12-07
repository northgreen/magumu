//! 真实用户控制面login→手工浏览器回调→授权→open→refresh→logout，逐请求审计。
use magumu_mcp::{
    Connection, HttpSettings, Lifecycle, ServerSettings, Settings,
    bridge::Bridge, component::*, oauth,
};
use magumu_run_controller::{
    Application, AttachmentStore, Tools, network_audit,
};
use serde_json::Value;
use std::{
    cell::RefCell, collections::BTreeMap, path::Path, process::Stdio, rc::Rc,
    time::Duration,
};

#[tokio::test]
async fn user_oauth_control_plane_refresh_logout_and_audit_match_real_server() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut child = tokio::process::Command::new("python3")
                .arg("-B")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../mcp/tests/fixtures/oauth_server.py"),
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
            let app = Application::new();
            app.start().await.unwrap();
            network_audit::install(
                &app,
                network_audit::Settings::default(),
                None,
            )
            .await
            .unwrap();
            let tools = Tools::in_application(app.clone());
            let bridge = Rc::new(Bridge::new(
                tools.clone(),
                AttachmentStore::new(root.path().join("attachments")),
            ));
            bridge.set_oauth_root(root.path().join("credentials"));
            bridge.install_audit(app.clone());
            let settings = Settings {
                servers: BTreeMap::from([(
                    "local".into(),
                    ServerSettings {
                        enabled: false,
                        oauth: Some(oauth::Settings {
                            client_id: Some("public-test".into()),
                            scopes: vec!["read".into()],
                        }),
                        connection: Connection::StreamableHttp(HttpSettings {
                            endpoint: format!("{base}/mcp"),
                            allow_private: true,
                            bearer_env: None,
                            lifecycle: Lifecycle::Initialize,
                            startup_ms: 3000,
                        }),
                    },
                )]),
            };
            app.install::<McpService>(McpServiceInputs {
                bridge: bridge.clone(),
                settings: Rc::new(RefCell::new(settings)),
            })
            .await
            .unwrap();
            let scope = app
                .scope("trusted-oauth-user", vec!["app.mcp/v1".into()])
                .await
                .unwrap();
            let client = McpServiceClient::new(
                scope.require("app.mcp/v1").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let url = client.login("local".into()).await.unwrap().unwrap();
            assert!(tools.snapshot().is_empty());
            let browser = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let response = browser.get(url).send().await.unwrap();
            let callback = response.headers()["location"].to_str().unwrap();
            assert_eq!(
                browser.get(callback).send().await.unwrap().status(),
                200
            );
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match client.authorize("local".into()).await.unwrap() {
                        Ok(()) => break,
                        Err(
                            magumu_run_controller::Error::InvalidTransition(_),
                        ) => tokio::task::yield_now().await,
                        Err(error) => panic!("OAuth授权失败：{error:?}"),
                    }
                }
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let candidates =
                client.open("local".into()).await.unwrap().unwrap();
            assert_eq!(candidates.len(), 1);
            assert!(tools.snapshot().is_empty());
            let approved =
                client.approve("local".into()).await.unwrap().unwrap();
            assert_eq!(approved.len(), 1);
            client.logout("local".into()).await.unwrap().unwrap();
            assert!(!tools.available(&approved[0]));
            let events: Vec<Value> =
                std::fs::read_to_string(root.path().join("events.jsonl"))
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["event"] == "refresh")
                    .count(),
                1
            );
            let audit = network_audit::Client::new(app.clone())
                .page(0, 100)
                .await
                .unwrap();
            let mcp = events
                .iter()
                .filter(|event| {
                    matches!(event["event"].as_str(), Some("mcp" | "delete"))
                })
                .count();
            let records = audit
                .records
                .iter()
                .filter(|record| {
                    record.start.purpose == network_audit::Purpose::Mcp
                })
                .count();
            // 独立对端GET405不记入业务事件，但SDK尝试同样必须有审计。
            assert!(records >= mcp);
            let oauth = audit
                .records
                .iter()
                .filter(|record| {
                    record.start.purpose == network_audit::Purpose::OAuth
                })
                .count();
            assert!(oauth >= 4);
            assert!(
                audit
                    .records
                    .iter()
                    .all(|record| record.finished_ms.is_some())
            );
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
            child.kill().await.unwrap();
        })
        .await;
}
