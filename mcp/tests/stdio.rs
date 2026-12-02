//! 以独立Python实现核对真实stdio、两种生命周期与逐请求取消。
use magumu_mcp::{Error, Lifecycle, Session, StdioSettings};
use rmcp::model::CallToolRequestParams;
use std::{collections::BTreeMap, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

fn settings(root: &Path, lifecycle: Lifecycle) -> StdioSettings {
    StdioSettings {
        command: "python3".into(),
        args: vec![
            "-B".into(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/server.py")
                .display()
                .to_string(),
            root.join("cancelled").display().to_string(),
        ],
        directory: root.into(),
        environment: BTreeMap::new(),
        lifecycle,
        startup_ms: 3000,
    }
}

#[tokio::test]
async fn initialize_lists_and_calls_independent_peer() {
    let root = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let session = Session::connect(
        &settings(root.path(), Lifecycle::Initialize),
        &cancel,
    )
    .await
    .unwrap();
    let page = session.tools(&cancel).await.unwrap();
    assert_eq!(page.tools.len(), 1);
    assert_eq!(page.tools[0].name, "echo");
    let result = session
        .call(CallToolRequestParams::new("echo"), &cancel)
        .await
        .unwrap();
    let content = serde_json::to_value(result).unwrap();
    assert_eq!(content["content"][0]["text"], "精确结果😀");
    session.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_tool_notifies_peer_without_replaying() {
    let root = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let session = Session::connect(
        &settings(root.path(), Lifecycle::Initialize),
        &cancel,
    )
    .await
    .unwrap();
    let marker = root.path().join("cancelled");
    let trigger = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(
        session.call(CallToolRequestParams::new("hang"), &cancel),
        trigger,
    );
    assert!(matches!(result, Err(Error::Cancelled)));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if std::fs::read_to_string(&marker)
                .is_ok_and(|text| text == "cancelled")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    session.close().await.unwrap();
}

#[tokio::test]
async fn discover_is_an_explicit_independent_lifecycle() {
    let root = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let session =
        Session::connect(&settings(root.path(), Lifecycle::Discover), &cancel)
            .await
            .unwrap();
    assert_eq!(session.tools(&cancel).await.unwrap().tools.len(), 1);
    session.close().await.unwrap();
}

#[tokio::test]
async fn invalid_or_missing_environment_fails_before_spawn() {
    let root = tempfile::tempdir().unwrap();
    let mut config = settings(root.path(), Lifecycle::Initialize);
    config.command = "nonexistent-must-not-run".into();
    config.environment.insert(
        "TOKEN".into(),
        "MAGUMU_MCP_TEST_MISSING_KEY_20261128".into(),
    );
    let result = Session::connect(&config, &CancellationToken::new()).await;
    assert!(matches!(result, Err(Error::MissingEnvironment(_))));
    config.environment.clear();
    config.startup_ms = 0;
    assert!(matches!(
        Session::connect(&config, &CancellationToken::new()).await,
        Err(Error::InvalidSettings)
    ));
    assert!(!root.path().join("cancelled").exists());
}
