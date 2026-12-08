//! 剪贴板是可替换能力：数据限额先于后端，退役后旧对象禁止复用。
use composition_compat::Error;
use composition_core::Error as CoreError;
use composition_host::Application;
use magumu_tui::components::clipboard::{
    Clipboard, ClipboardClient, ClipboardError, ClipboardInputs, INTERFACE,
    MAX_TEXT_BYTES,
};

#[tokio::test]
async fn clipboard_replacement_rejects_old_clients_and_releases_endpoints() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let root = app.scope_root("clipboard.owner", vec![]).await.unwrap();
            let inputs = || ClipboardInputs {
                settings: Default::default(),
                application: app.clone(),
                root: root.context(),
            };
            let service = app.install::<Clipboard>(inputs()).await.unwrap();
            let original = {
                let scope = app
                    .scope("clipboard.first", vec![INTERFACE.into()])
                    .await
                    .unwrap();
                let object = scope.require(INTERFACE).await.unwrap();
                let client =
                    ClipboardClient::new(object.clone(), scope.context())
                        .unwrap();
                assert_eq!(
                    client
                        .write_text("x".repeat(MAX_TEXT_BYTES + 1))
                        .await
                        .unwrap(),
                    Err(ClipboardError::TooLarge),
                    "无显示服务也先返回领域限额错误，不触发后端"
                );
                scope.close().await.unwrap();
                object
            };

            service.retire().await.unwrap();
            app.install::<Clipboard>(inputs()).await.unwrap();
            app.runtime().settle().await.unwrap();
            let scope = app
                .scope("clipboard.replacement", vec![INTERFACE.into()])
                .await
                .unwrap();
            let current = scope.require(INTERFACE).await.unwrap();
            assert_ne!(original.owner_identity(), current.owner_identity());
            let old = ClipboardClient::new(original, scope.context()).unwrap();
            let result = old.write_text(String::new()).await;
            assert!(matches!(
                result,
                Err(Error::Core(CoreError::StaleActivation))
            ));
            let fresh = ClipboardClient::new(current, scope.context()).unwrap();
            assert_eq!(
                fresh
                    .write_text("x".repeat(MAX_TEXT_BYTES + 1))
                    .await
                    .unwrap(),
                Err(ClipboardError::TooLarge)
            );
            scope.close().await.unwrap();
            root.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
