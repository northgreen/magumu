//! 独立对端核对真实图片、领域失败、坏帧及资源安全边界。
use magumu_mcp::{Lifecycle, StdioSettings, bridge::Bridge};
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_run_controller::{
    Application, AttachmentStore, ContentBlock, Error, ToolContext, Tools,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

fn settings(root: &Path, mode: &str) -> StdioSettings {
    StdioSettings {
        command: "python3".into(),
        args: vec![
            "-B".into(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/evidence_server.py")
                .display()
                .to_string(),
            root.display().to_string(),
            mode.into(),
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
        progress: tokio::sync::mpsc::channel(8).0,
    }
}
async fn content_case(mode: &str) {
    let root = tempfile::tempdir().unwrap();
    let app = Application::new();
    // 提供者挂载需要start创建的应用根作用域。
    app.start().await.unwrap();
    tool_provider::install(&app, root.path()).await;
    let tools = Tools::in_application(app.clone());
    let store = AttachmentStore::new(root.path().join("attachments"));
    store.attach(&app).unwrap();
    let bridge = Bridge::new(tools.clone(), store.clone());
    let cancel = CancellationToken::new();
    bridge
        .connect("evidence".into(), &settings(root.path(), mode), &cancel)
        .await
        .unwrap();
    let spec = bridge.approve("evidence").unwrap().remove(0);
    bridge.ready().await.unwrap();
    let private = root.path().join("private.txt");
    std::fs::write(&private, "PRIVATE_CONTENT_MUST_STAY_LOCAL").unwrap();
    let result = tools
        .execute_content_checked(&spec, context(root.path()), json!({}), || {
            Box::pin(async { Ok(()) })
        })
        .await;
    if matches!(mode, "error" | "unsupported") {
        assert!(matches!(result, Err(Error::InvalidOutput(_))));
    } else {
        let output = result.unwrap();
        assert_eq!(output.value["content"][0]["text"], "first");
        assert_eq!(
            output.value["structuredContent"]["nested"]["exact"],
            json!([1, "原结构", null])
        );
        assert_eq!(output.value["_meta"]["fixture"]["retained"], true);
        if mode == "image" {
            let ContentBlock::Image { image } = &output.content[0] else {
                panic!()
            };
            let bytes = store.read(image).await.unwrap();
            assert_eq!(
                bytes,
                std::fs::read(root.path().join("expected.png")).unwrap()
            );
            assert_eq!(image.digest, format!("{:x}", Sha256::digest(&bytes)));
            assert_eq!((image.width, image.height), (2, 1));
            let pixels = image::load_from_memory(&bytes).unwrap().to_rgb8();
            assert_eq!(pixels.get_pixel(0, 0).0, [255, 0, 0]);
            assert_eq!(pixels.get_pixel(1, 0).0, [0, 255, 0]);
            assert_eq!(
                output.value["content"][1]["image"]["digest"],
                image.digest
            );
            assert!(output.value["content"][1].get("data").is_none());
        } else {
            assert_eq!(output.value["content"][1]["type"], "resource_link");
            assert_eq!(
                output.value["content"][1]["uri"],
                reqwest013::Url::from_file_path(&private).unwrap().as_str()
            );
            assert!(
                !output
                    .value
                    .to_string()
                    .contains("PRIVATE_CONTENT_MUST_STAY_LOCAL")
            );
            assert!(!root.path().join("resource-requested").exists());
            assert!(output.content.is_empty());
        }
    }
    assert!(root.path().join("effect").exists());
    bridge.close_all().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
#[tokio::test]
async fn image_pixels_digest_and_original_structure_survive_tools_boundary() {
    tokio::task::LocalSet::new()
        .run_until(content_case("image"))
        .await;
}
#[tokio::test]
async fn is_error_is_typed_failure_and_never_success() {
    tokio::task::LocalSet::new()
        .run_until(content_case("error"))
        .await;
}
#[tokio::test]
async fn unsupported_second_content_is_rejected_instead_of_first_text_success()
{
    tokio::task::LocalSet::new()
        .run_until(content_case("unsupported"))
        .await;
}
#[tokio::test]
async fn resource_link_stays_remote_data_and_never_reads_local_private_file() {
    tokio::task::LocalSet::new()
        .run_until(content_case("link"))
        .await;
}
#[tokio::test]
async fn cursor_cycle_oversized_frame_bad_json_and_bad_schema_are_bounded() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in ["cursor", "oversized", "malformed", "schema"] {
                let root = tempfile::tempdir().unwrap();
                let app = Application::new();
                app.start().await.unwrap();
                let tools = Tools::in_application(app.clone());
                let bridge = Bridge::new(
                    tools.clone(),
                    AttachmentStore::new(root.path().join("attachments")),
                );
                let cancel = CancellationToken::new();
                let result = tokio::time::timeout(
                    Duration::from_secs(5),
                    bridge.connect(
                        "bad".into(),
                        &settings(root.path(), mode),
                        &cancel,
                    ),
                )
                .await;
                assert!(result.is_ok(), "{mode}:对端拒绝须有界终止");
                let error = result.unwrap().unwrap_err();
                if mode == "cursor" {
                    assert!(matches!(&error, Error::Configuration(text)
                    if text.contains("游标循环")));
                    assert_eq!(
                        std::fs::read_to_string(root.path().join("pages"))
                            .unwrap()
                            .lines()
                            .count(),
                        2
                    );
                } else if mode == "schema" {
                    assert!(matches!(error, Error::Configuration(_)));
                } else {
                    assert!(matches!(error, Error::Protocol(_)));
                }
                assert!(!root.path().join("effect").exists());
                assert!(tools.snapshot().is_empty());
                bridge.close_all().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }
        })
        .await;
}
#[tokio::test]
async fn explicit_non_text_resource_and_prompt_are_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let bridge = Bridge::new(
                Tools::in_application(app.clone()),
                AttachmentStore::new(root.path().join("attachments")),
            );
            let cancel = CancellationToken::new();
            bridge
                .connect(
                    "material".into(),
                    &settings(root.path(), "image"),
                    &cancel,
                )
                .await
                .unwrap();
            assert!(matches!(
                bridge
                    .resource("material", "mcp://fixture/blob".into(), &cancel)
                    .await,
                Err(Error::InvalidOutput(_))
            ));
            assert!(matches!(
                bridge
                    .prompt(
                        "material",
                        "image-preset".into(),
                        BTreeMap::new(),
                        &cancel
                    )
                    .await,
                Err(Error::InvalidOutput(_))
            ));
            assert!(!root.path().join("effect").exists());
            bridge.close_all().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
