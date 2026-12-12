//! 临时库经真实 core 作用域读取、确认和关闭。
use super::*;
use crate::{Application, ProjectIdentity};

#[tokio::test]
async fn managed_history_pages_survive_reopen_and_release_owner() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let application = Application::new();
    application.start().await.unwrap();
    let store = Store::default();
    application
        .install::<HistoryService>(HistoryServiceInputs {
            path: path.clone(),
            chunk_bytes: 64,
            metadata_bytes: 4096,
            cache_kib: 256,
            store: store.clone(),
        })
        .await
        .unwrap();
    let scope = application
        .scope("test.history", vec![INTERFACE.into()])
        .await
        .unwrap();
    let context = scope.context();
    let object = context.require_object(INTERFACE).await.unwrap();
    let client = HistoryServiceClient::new(object, context).unwrap();
    let message = Message::text("assistant", "连续运行的原文🦀".repeat(256));
    let source = SourceRef {
        project: ProjectIdentity {
            id: "isolated-test".into(),
        },
        session: u64::MAX,
        message: u64::MAX,
        part: crate::SourcePart::Message,
        call: None,
        digest: 123,
    };
    let receipt = client
        .append("append-one".into(), source, 0, 1, message.clone())
        .await
        .unwrap()
        .unwrap();
    let view = client.freeze(receipt.clone()).await.unwrap().unwrap();
    let metadata = client
        .directory(
            view.clone(),
            None,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(metadata.items.len(), 1);
    assert_eq!(metadata.items[0].source.message, u64::MAX);
    let mut cursor = None;
    let mut content = Vec::new();
    loop {
        let page = client
            .read(
                view.clone(),
                u64::MAX,
                BodyField::Content,
                cursor,
                PageBudget {
                    items: 2,
                    bytes: 128,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert!(page.bytes.len() <= 128);
        assert!(std::str::from_utf8(&page.bytes).is_ok());
        content.extend(page.bytes);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(content, message.content.as_bytes());
    assert_eq!(
        client.receipt("append-one".into()).await.unwrap().unwrap(),
        Some(receipt.clone())
    );
    scope.close().await.unwrap();
    drop(client);
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    assert!(store.lock().unwrap().closed);
    assert!(store.lock().unwrap().connection.is_none());

    let reopened = HistoryStore::open(&path, 64, 4096, 256).unwrap();
    assert_eq!(reopened.receipt("append-one").unwrap(), Some(receipt));
    let page = reopened
        .directory(
            &view,
            None,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

#[tokio::test]
async fn failed_initialization_releases_registered_storage_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let application = Application::new();
            application.start().await.unwrap();
            let store = Store::default();
            let result = application
                .install::<HistoryService>(HistoryServiceInputs {
                    path: directory.path().join("invalid.sqlite"),
                    chunk_bytes: 0,
                    metadata_bytes: 4096,
                    cache_kib: 256,
                    store: store.clone(),
                })
                .await;
            assert!(result.is_err());
            assert!(store.lock().unwrap().closed);
            assert!(store.lock().unwrap().connection.is_none());
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
