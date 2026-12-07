//! 显式拥有型模块位置与冻结映像摘要；任何模块入口执行之前拒绝被替换的文件。
use magumu_acp::{ModuleLocation, loader::Loaded};

#[test]
fn location_requires_absolute_path_and_complete_sha256() {
    assert!(ModuleLocation::new("relative.so".into(), "0".repeat(64)).is_err());
    let directory = tempfile::tempdir().unwrap();
    assert!(
        ModuleLocation::new(directory.path().join("module"), "oops".into())
            .is_err()
    );
    assert!(
        ModuleLocation::new(directory.path().join("module"), "z".repeat(64))
            .is_err()
    );
}
#[tokio::test]
async fn changed_bytes_are_rejected_before_native_loading() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("module.bin");
            std::fs::write(&path, b"original-published-content").unwrap();
            let location = ModuleLocation::for_development(&path).unwrap();
            std::fs::write(&path, b"replaced-before-dlopen").unwrap();
            let app = magumu_run_controller::Application::new();
            app.start().await.unwrap();
            let error = match Loaded::open(&app, &location).await {
                Ok(_) => panic!("被替换的映像进入了模块加载"),
                Err(error) => error,
            };
            assert!(
                matches!(error, magumu_run_controller::Error::Protocol(message)
            if message.contains("冻结映像") && message.contains("摘要"))
            );
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
