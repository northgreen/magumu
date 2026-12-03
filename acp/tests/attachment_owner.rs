//! ACP 接线复用共享附件 owner，并保留完整契约校验。
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use composition_compat::{ExportObject, Shape};
use magumu_orchestration::{
    Application, AttachmentStore, module_capabilities::attachments,
};
use std::collections::BTreeMap;

#[tokio::test]
async fn managed_read_preserves_authority_and_store_validation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            tool_provider::install(&app, root.path()).await;
            app.start().await.unwrap();
            let store = AttachmentStore::new(root.path().join("attachments"));
            store.attach(&app).unwrap();
            attachments::install(&app, store.clone()).await.unwrap();
            let name = attachments::Attachments::interface_id().key();
            let denied =
                app.scope_root("no-attachments", vec![]).await.unwrap();
            assert!(denied.require(&name).await.is_err());
            denied.close().await.unwrap();
            let scope = app
                .scope_root("image-reader", vec![name.clone()])
                .await
                .unwrap();
            let client = attachments::AttachmentsClient::new(
                scope.require(&name).await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(2, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let bytes = png.into_inner();
            let image = client
                .import(bytes.clone(), "受管读校验".into())
                .await
                .unwrap()
                .unwrap();
            let read: composition_compat::Bytes =
                client.read(image.clone()).await.unwrap().unwrap();
            assert_eq!(read.0, bytes);
            assert_eq!(store.read(&image).await.unwrap(), bytes);

            let mut forged = image.clone();
            forged.bytes += 1;
            assert_invalid(client.read(forged).await.unwrap(), "大小");
            let mut forged = image.clone();
            forged.width += 1;
            assert_invalid(client.read(forged).await.unwrap(), "描述");
            let mut forged = image.clone();
            forged.digest = "../outside".into();
            assert_invalid(client.read(forged).await.unwrap(), "身份");
            let path = store.root().join(&image.digest);
            let mut corrupt = bytes;
            corrupt[0] ^= 1;
            std::fs::write(&path, corrupt).unwrap();
            assert_invalid(client.read(image.clone()).await.unwrap(), "摘要");
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(
                    magumu_orchestration::attachments::MAX_IMAGE_BYTES as u64
                        + 1,
                )
                .unwrap();
            let mut oversized = image.clone();
            oversized.bytes =
                magumu_orchestration::attachments::MAX_IMAGE_BYTES as u64 + 1;
            assert_invalid(client.read(oversized).await.unwrap(), "大小");
            std::fs::remove_file(path).unwrap();
            assert_invalid(client.read(image).await.unwrap(), "缺失");
            drop(client);
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

fn assert_invalid(
    result: magumu_orchestration::Result<composition_compat::Bytes>,
    reason: &str,
) {
    assert!(matches!(
        result,
        Err(magumu_orchestration::Error::InvalidArguments(message))
            if message.contains(reason)
    ));
}

#[tokio::test]
async fn backend_reuses_existing_attachment_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            tool_provider::install(&app, root.path()).await;
            app.start().await.unwrap();
            let store = AttachmentStore::new(root.path().join("attachments"));
            store.attach(&app).unwrap();
            attachments::install(&app, store).await.unwrap();
            let name = attachments::Attachments::interface_id().key();
            let before = app.provider(&name).await.unwrap().unwrap();

            magumu_acp::backend::install(&app, &BTreeMap::new())
                .await
                .unwrap();

            assert_eq!(app.provider(&name).await.unwrap(), Some(before));
            let scope = app
                .scope_root("attachment-consumer", vec![name.clone()])
                .await
                .unwrap();
            let client = attachments::AttachmentsClient::new(
                scope.require(&name).await.unwrap(),
                scope.context(),
            )
            .unwrap();
            drop(client);
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn backend_rejects_attachment_contract_mismatch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let mut contract = attachments::Attachments::contract();
            contract.methods.get_mut("import").unwrap().output = Shape::Null;
            app.interfaces().declare_contract(contract).unwrap();

            let error = magumu_acp::backend::install(&app, &BTreeMap::new())
                .await
                .unwrap_err();

            assert!(matches!(
                error,
                magumu_orchestration::Error::Protocol(message)
                    if message.contains("ContractMismatch")
                        && message.contains("agent.module_attachments/v2")
            ));
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
