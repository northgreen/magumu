//! 真实core能力调用验证图片只写入原owner的Buffer，测试存储与用户状态隔离。
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::*;
use magumu_tui::{
    Bindings,
    components::{DesktopClient, DesktopSession, ImageImportClient},
};
use std::{collections::BTreeMap, rc::Rc};
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

#[tokio::test]
async fn image_import_owns_buffer_and_rejects_cross_owner_or_stale_revision() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let application = Application::new();
            application.start().await.unwrap();
            tool_provider::install(&application, root.path()).await;
            let magumu_run_controller::StartedSession {
                client,
                runtime: _runtime,
            } = start_in_application(
                application.clone(),
                magumu_run_controller::AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap();
            let desktop = DesktopSession::mount(&client, Bindings::default())
                .await
                .unwrap();
            let store = AttachmentStore::new(root.path().join("attachments"));
            store.attach(&application).unwrap();
            desktop.configure_attachment_store(store.clone());
            let scope = application
                .scope(
                    "image.owner",
                    vec!["ui.desktop/v3".into(), "ui.image_import/v1".into()],
                )
                .await
                .unwrap();
            let context = scope.context();
            let api = DesktopClient::new(
                scope.require("ui.desktop/v3").await.unwrap(),
                context.clone(),
            )
            .unwrap();
            let buffer = api
                .attach("test.images".into(), "图片测试".into())
                .await
                .unwrap();
            let buffer = magumu_tui::components::BufferClient::new(
                buffer.object,
                context.clone(),
            )
            .unwrap();
            let importer = ImageImportClient::new(
                scope.require("ui.image_import/v1").await.unwrap(),
                context,
            )
            .unwrap();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(16, 16)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let revision = buffer.revision().await.unwrap();
            let (new_revision, image) = importer
                .present(
                    "test.images".into(),
                    revision,
                    bytes.get_ref().clone(),
                    "owned bytes".into(),
                )
                .await
                .unwrap();
            assert!(new_revision > revision);
            assert_eq!(store.read(&image).await.unwrap(), *bytes.get_ref());
            assert!(buffer.text().await.unwrap().contains("16×16"));
            assert!(
                importer
                    .present(
                        "test.images".into(),
                        revision,
                        bytes.get_ref().clone(),
                        "stale".into()
                    )
                    .await
                    .is_err()
            );
            let other = application
                .scope("image.other", vec!["ui.image_import/v1".into()])
                .await
                .unwrap();
            let other_importer = ImageImportClient::new(
                other.require("ui.image_import/v1").await.unwrap(),
                other.context(),
            )
            .unwrap();
            assert!(
                other_importer
                    .present(
                        "test.images".into(),
                        new_revision,
                        bytes.get_ref().clone(),
                        "forged".into()
                    )
                    .await
                    .is_err()
            );
            assert!(
                importer
                    .present(
                        "test.images".into(),
                        new_revision,
                        b"/etc/passwd".to_vec(),
                        "path".into()
                    )
                    .await
                    .is_err()
            );
            other.close().await.unwrap();
            scope.close().await.unwrap();
            desktop.close().await.unwrap();
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
