//! 真实stdio经宿主Tools组件调用；复核Schema、授权、撤销和资源归零。
use magumu_mcp::{
    Lifecycle, StdioSettings,
    bridge::{Bridge, tool_name},
};
use magumu_run_controller::{
    Application, AttachmentStore, Error, ToolContext, Tools,
};
use std::{collections::BTreeMap, path::Path, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn settings(root: &Path) -> StdioSettings {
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
        lifecycle: Lifecycle::Initialize,
        startup_ms: 3000,
    }
}
fn context(root: &Path) -> ToolContext {
    ToolContext {
        subject: magumu_run_controller::ExecutionSubject::Task(2),
        agent: 1,
        task: 2,
        run: 3,
        workspace: root.into(),
        cancel: CancellationToken::new(),
        progress: mpsc::channel(16).0,
    }
}

#[tokio::test]
async fn approved_tools_use_original_core_and_revoke_exact_generation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let tools = Tools::in_application(app.clone());
            let bridge = Rc::new(Bridge::new(
                tools.clone(),
                AttachmentStore::new(root.path().join("attachments")),
            ));
            app.install::<magumu_mcp::component::McpService>(
                magumu_mcp::component::McpServiceInputs {
                    bridge: bridge.clone(),
                    settings: Default::default(),
                },
            )
            .await
            .unwrap();

            let candidates = bridge
                .connect(
                    "local".into(),
                    &settings(root.path()),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(candidates[0].name, tool_name("local", "echo"));
            assert!(tools.snapshot().is_empty());
            let approved = bridge.approve("local").unwrap();
            let spec = &approved[0];
            assert!(spec.default_policy.is_none());
            assert_ne!(spec.generation, 0);
            tools.ready().await.unwrap();

            let denied = tools
                .execute_checked(
                    spec,
                    context(root.path()),
                    serde_json::json!({}),
                    || {
                        Box::pin(async {
                            Err(Error::PermissionDenied("字段策略拒绝".into()))
                        })
                    },
                )
                .await;
            assert!(matches!(denied, Err(Error::PermissionDenied(_))));
            let output = tools
                .execute(spec, context(root.path()), serde_json::json!({}))
                .await
                .unwrap();
            assert_eq!(output["content"][0]["text"], "精确结果😀");

            let cancel = CancellationToken::new();
            let resources =
                bridge.resources("local", None, &cancel).await.unwrap();
            let resource = bridge
                .resource("local", resources.entries[0].name.clone(), &cancel)
                .await
                .unwrap();
            assert_eq!(resource[0].text, "明确选取的资源");
            let prompts = bridge.prompts("local", None, &cancel).await.unwrap();
            let prompt = bridge
                .prompt(
                    "local",
                    prompts.entries[0].name.clone(),
                    BTreeMap::from([("subject".into(), "受管工具".into())]),
                    &cancel,
                )
                .await
                .unwrap();
            assert_eq!(prompt[0].role, "user");
            assert_eq!(prompt[0].text, "仅供用户检查：受管工具");

            bridge.refresh("local", &cancel).await.unwrap();
            assert_eq!(tools.snapshot()[0].generation, spec.generation);
            tools
                .execute(
                    spec,
                    context(root.path()),
                    serde_json::json!({"flag": "remove"}),
                )
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while tools.available(spec) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(bridge.approve("local").unwrap().is_empty());

            bridge.close("local").await.unwrap();
            assert!(!tools.available(spec));
            assert!(matches!(
                tools
                    .execute(spec, context(root.path()), serde_json::json!({}))
                    .await,
                Err(Error::ToolUnavailable(_))
            ));
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn root_shutdown_closes_owned_session_without_a_second_runtime() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let tools = Tools::in_application(app.clone());
            let bridge = Rc::new(Bridge::new(
                tools.clone(),
                AttachmentStore::new(root.path().join("attachments")),
            ));
            app.install::<magumu_mcp::component::McpService>(
                magumu_mcp::component::McpServiceInputs {
                    bridge: bridge.clone(),
                    settings: Default::default(),
                },
            )
            .await
            .unwrap();
            bridge
                .connect(
                    "local".into(),
                    &settings(root.path()),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            bridge.approve("local").unwrap();
            tools.ready().await.unwrap();
            app.shutdown().await.unwrap();
            assert!(tools.snapshot().is_empty());
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
