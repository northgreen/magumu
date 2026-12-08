//! 真实core工具调用：逐字重建、版本、路径、图片和有界literal检索。
use magumu_run_controller::*;
use magumu_tools_provider::FileFailure;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[path = "file_pages/cache.rs"]
mod cache;

struct Harness {
    root: tempfile::TempDir,
    app: Application,
    tools: Tools,
    _registrations: Vec<Registration>,
}
impl Harness {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let app = Application::new();
        // 先创建应用根作用域，再安装工具提供者。
        app.start().await.unwrap();
        tool_provider::install(&app, root.path()).await;
        let tools = Tools::in_application(app.clone());
        let store = AttachmentStore::new(root.path().join("attachments"));
        let registrations = tools.builtins_with_attachments(store).unwrap();
        Self {
            root,
            app,
            tools,
            _registrations: registrations,
        }
    }
    async fn call(&self, name: &str, args: Value) -> Result<ToolOutput> {
        let spec = self
            .tools
            .snapshot()
            .into_iter()
            .find(|spec| spec.name == name)
            .unwrap();
        let context = ToolContext {
            subject: magumu_run_controller::ExecutionSubject::Task(2),
            agent: 1,
            task: 2,
            run: 3,
            workspace: self.root.path().to_path_buf(),
            cancel: CancellationToken::new(),
            progress: tokio::sync::mpsc::channel(1).0,
        };
        self.tools
            .execute_content_checked(&spec, context, args, || {
                Box::pin(async { Ok(()) })
            })
            .await
    }
    async fn read(&self, args: Value) -> Value {
        self.call("fs.read", args).await.unwrap().value
    }
}

#[tokio::test]
async fn pages_reconstruct_unicode_crlf_long_lines_and_exact_line_ranges() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let original = format!("首行\r\n{}\r\n末尾无换行", "  中👨‍👩‍👧‍👦e\u{301}".repeat(4000));
            std::fs::write(harness.root.path().join("text"), &original).unwrap();
            let mut args = json!({"path":"text", "max_bytes":1024, "max_chars":512, "limit":2});
            let mut reconstructed = String::new();
            let mut count = 0;
            loop {
                let page = harness.read(args.clone()).await;
                let text = page["text"].as_str().unwrap();
                assert!(!text.is_empty());
                assert!(text.len() <= 1024);
                assert!(text.chars().count() <= 512);
                assert!(!text.ends_with('\r'));
                if page["complete"] == false {
                    assert!(page["total_lines"].is_null());
                }
                reconstructed.push_str(text);
                count += 1;
                if page["complete"] == true {
                    assert!(page["next"].is_null());
                    assert_eq!(page["total_lines"], 3);
                    break;
                }
                args["cursor"] = page["next"].clone();
            }
            assert!(count > 100, "确实执行了长行多页断言");
            assert_eq!(reconstructed.as_bytes(), original.as_bytes());
            let page = harness
                .read(json!({"path":"text", "start_line":3, "end_line":3}))
                .await;
            assert_eq!(page["text"], "末尾无换行");
            assert_eq!(page["complete"], true);
            std::fs::write(harness.root.path().join("short"), "一\r\n二\r\n三\n").unwrap();
            let page = harness
                .read(json!({"path":"short", "start_line":2, "end_line":2}))
                .await;
            assert_eq!(page["text"], "二\r\n");
            assert_eq!(page["complete"], true);
            assert!(page["total_lines"].is_null());
            std::fs::write(harness.root.path().join("empty"), "").unwrap();
            let page = harness.read(json!({"path":"empty"})).await;
            assert_eq!(page["text"], "");
            assert_eq!(page["total_lines"], 0);
            assert_eq!(page["complete"], true);
            harness.app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn absolute_paths_versions_invalid_ranges_and_image_conflicts_are_explicit()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let path = harness.root.path().join("text");
            std::fs::write(&path, "一\r\n二\n").unwrap();
            let relative = harness.read(json!({"path":"text", "limit":1})).await;
            let absolute = harness.read(json!({"path":path, "limit":1})).await;
            assert_eq!(relative["text"], absolute["text"]);
            assert_eq!(relative["version"], absolute["version"]);
            std::fs::write(&path, "改\r\n二\n").unwrap();
            assert!(matches!(
                harness
                    .call("fs.read", json!({"path":"text", "cursor":relative["next"]}))
                    .await,
                Err(Error::SourceChanged { .. })
            ));
            for args in [
                json!({"path":"text", "start_line":0}),
                json!({"path":"text", "limit":0}),
                json!({"path":"text", "start_line":9}),
                json!({"path":"text", "start_line":2, "end_line":1}),
                json!({"path":"text", "start_line":1, "cursor":relative["next"]}),
            ] {
                assert!(matches!(
                    harness.call("fs.read", args).await,
                    Err(Error::InvalidArguments(_))
                ));
            }
            assert!(matches!(
                harness.call("fs.read", json!({"path":"missing"})).await,
                Err(Error::FileAccess {
                    reason: FileFailure::Missing,
                    ..
                })
            ));
            assert!(matches!(
                harness.call("fs.read", json!({"path":"."})).await,
                Err(Error::FileAccess {
                    reason: FileFailure::NotRegular,
                    ..
                })
            ));
            let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
            image.save(harness.root.path().join("test.png")).unwrap();
            let output = harness
                .call("fs.read", json!({"path":"test.png"}))
                .await
                .unwrap();
            assert!(matches!(
                output.content.as_slice(),
                [ContentBlock::Image { .. }]
            ));
            assert!(matches!(
                harness
                    .call("fs.read", json!({"path":"test.png", "limit":1}))
                    .await,
                Err(Error::InvalidArguments(_))
            ));
            harness.app.shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn path_normalization_preserves_symlink_semantics_and_classifies_failures() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("inside")).unwrap();
    std::fs::write(root.path().join("text"), "a").unwrap();
    assert_eq!(
        resolve(root.path(), "inside/../text", false).unwrap(),
        resolve(
            root.path(),
            root.path().join("text").to_str().unwrap(),
            false
        )
        .unwrap()
    );
    for path in ["../escape", "/etc/passwd"] {
        assert!(matches!(
            resolve(root.path(), path, true),
            Err(Error::FileAccess {
                reason: FileFailure::OutsideWorkspace,
                ..
            })
        ));
    }
    assert!(matches!(
        resolve(root.path(), "C:\\temp\\file", false),
        Err(Error::FileAccess {
            reason: FileFailure::InvalidPath,
            ..
        })
    ));
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("link"))
            .unwrap();
        assert!(matches!(
            resolve(root.path(), "link/new", true),
            Err(Error::FileAccess {
                reason: FileFailure::OutsideWorkspace,
                ..
            })
        ));
        std::os::unix::fs::symlink(
            root.path().join("inside"),
            root.path().join("safe"),
        )
        .unwrap();
        assert_eq!(
            resolve(root.path(), "safe/../text", false).unwrap(),
            root.path().join("text")
        );
    }
}

#[tokio::test]
async fn literal_search_pages_are_locatable_and_skip_special_files() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            std::fs::create_dir(harness.root.path().join("src")).unwrap();
            let text = "开始\r\nneedle.*\r\n中间\r\nneedle.*\r\n结束\r\n";
            std::fs::write(harness.root.path().join("src/a"), text).unwrap();
            #[cfg(unix)]
            {
                use nix::{sys::stat::Mode, unistd::mkfifo};
                mkfifo(&harness.root.path().join("src/fifo"), Mode::S_IRUSR).unwrap();
                std::os::unix::fs::symlink("/etc/passwd", harness.root.path().join("src/link"))
                    .unwrap();
            }
            let first = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                harness.call(
                    "fs.search",
                    json!({"path":"src", "query":"needle.*", "limit":1, "context":1}),
                ),
            )
            .await
            .unwrap()
            .unwrap()
            .value;
            assert_eq!(first["matches"][0]["line"], 2);
            assert_eq!(first["matches"][0]["path"], "src/a");
            assert_eq!(first["matches"][0]["read_start_line"], 1);
            assert_eq!(first["matches"][0]["read_end_line"], 3);
            assert_eq!(first["complete"], false);
            let second = harness
                .call(
                    "fs.search",
                    json!({"path":"src", "query":"needle.*", "limit":1,
            "context":1, "cursor":first["next"]}),
                )
                .await
                .unwrap()
                .value;
            assert_eq!(second["matches"][0]["line"], 4);
            let none = harness
                .call("fs.search", json!({"path":"src", "query":"absent"}))
                .await
                .unwrap()
                .value;
            assert_eq!(none["matches"], json!([]));
            assert_eq!(none["complete"], true);
            std::fs::write(harness.root.path().join("src/a"), "changed").unwrap();
            assert!(matches!(
                harness
                    .call(
                        "fs.search",
                        json!({"path":"src", "query":"needle.*",
            "context":1, "cursor":first["next"]})
                    )
                    .await,
                Err(Error::SourceChanged { .. })
            ));
            assert!(matches!(
                harness
                    .call(
                        "fs.search",
                        json!({"path":"src", "query":"a", "mode":"regex"})
                    )
                    .await,
                Err(Error::InvalidArguments(_))
            ));
            harness.app.shutdown().await.unwrap();
        })
        .await;
}
