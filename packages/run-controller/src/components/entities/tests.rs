//! 生产 Journal 的版本化目录、正文及变更通过真实 core 调用读取。
mod active;
use crate::{Application, Journal, Snapshot};
use magumu_session_api::components::entities::{Client, INTERFACE};
use magumu_session_api::entity_query::*;
use magumu_session_api::history::{HistoryError, PageBudget};
use proptest::prelude::*;

fn budget() -> PageBudget {
    PageBudget {
        items: 1,
        bytes: 1024,
    }
}

fn notice_key(index: usize) -> EntityKey {
    EntityKey {
        namespace: "notices".into(),
        owner: String::new(),
        key: format!("{index:020}"),
    }
}

async fn body(client: &Client, view: &EntityView, key: &EntityKey) -> Vec<u8> {
    let mut cursor = None;
    let mut bytes = Vec::new();
    loop {
        let page = client
            .read(view.clone(), key.clone(), cursor.clone(), budget())
            .await
            .unwrap()
            .unwrap();
        assert!(page.bytes.len() <= budget().bytes);
        assert!(!page.bytes.is_empty());
        bytes.extend(page.bytes);
        let Some(next) = page.next else {
            return bytes;
        };
        if let Some(previous) = &cursor {
            assert!(next.byte_offset > previous.byte_offset);
        }
        cursor = Some(next);
    }
}

async fn shared_pages(text: String) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("journal.jsonl");
    let (journal, _) = Journal::open(&source).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let writer = super::super::journal::install(&application, journal)
        .await
        .unwrap();
    let mut snapshot = Snapshot {
        sequence: 1,
        next_id: 7,
        notices: vec![text.clone(), "待删除通知".into()],
        ..Snapshot::default()
    };
    writer.append(&snapshot).await.unwrap();
    let client = Client::new(application.clone());
    let view = client.view().await.unwrap().unwrap();
    assert_eq!((view.sequence, view.next_id), (1, 7));
    let first = client
        .directory(
            view.clone(),
            "notices".into(),
            String::new(),
            None,
            budget(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.items.len(), 1);
    assert!(first.bytes <= budget().bytes);
    assert_eq!(first.items[0].key, notice_key(0));
    let second = client
        .directory(
            view.clone(),
            "notices".into(),
            String::new(),
            first.next,
            budget(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].key, notice_key(1));
    assert!(second.next.is_none());

    // 新提交可以更新和删除实体，旧根继续读取原版本。
    snapshot.sequence += 1;
    snapshot.notices = vec![format!("已更新{text}")];
    writer.append(&snapshot).await.unwrap();
    let latest = client.view().await.unwrap().unwrap();
    assert!(latest.generation > view.generation);
    assert_eq!(
        body(&client, &view, &notice_key(0)).await,
        serde_json::to_vec(&text).unwrap()
    );
    assert_eq!(
        body(&client, &latest, &notice_key(0)).await,
        serde_json::to_vec(&snapshot.notices[0]).unwrap()
    );
    assert_eq!(
        body(&client, &view, &notice_key(1)).await,
        serde_json::to_vec("待删除通知").unwrap()
    );
    assert!(matches!(
        client
            .read(latest.clone(), notice_key(1), None, budget(),)
            .await
            .unwrap(),
        Err(HistoryError::MissingSource) | Err(HistoryError::SourceDeleted)
    ));

    let mut cursor = None;
    let mut changes = Vec::new();
    loop {
        let page = client
            .changes(latest.clone(), view.generation, cursor, budget())
            .await
            .unwrap()
            .unwrap();
        assert!(page.items.len() <= budget().items);
        assert!(page.bytes <= budget().bytes);
        changes.extend(page.items);
        let Some(next) = page.next else { break };
        cursor = Some(next);
    }
    let upsert = changes
        .iter()
        .find(|entry| entry.metadata.key == notice_key(0))
        .unwrap();
    assert!(!upsert.deleted);
    let removed = changes
        .iter()
        .find(|entry| entry.metadata.key == notice_key(1))
        .unwrap();
    assert!(removed.deleted);
    assert!(changes.iter().all(|entry| {
        view.generation < entry.generation
            && entry.generation <= latest.generation
    }));
    assert_eq!(
        changes
            .iter()
            .filter(|entry| { entry.metadata.key == notice_key(0) })
            .count(),
        1
    );
    assert_eq!(
        changes
            .iter()
            .filter(|entry| { entry.metadata.key == notice_key(1) })
            .count(),
        1
    );

    assert_eq!(
        application.provider(INTERFACE).await.unwrap(),
        application
            .provider(super::super::journal::STORAGE)
            .await
            .unwrap()
    );
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    assert!(matches!(
        client.view().await,
        Err(crate::Error::Protocol(_))
    ));
    // 旧客户端仍存活时，关闭回执也必须释放来源独占锁。
    let (reopened, restored) = Journal::open(&source).unwrap();
    assert_eq!(restored.notices, snapshot.notices);
    assert_eq!(reopened.entity_view().unwrap().binding, latest.binding);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]
    #[test]
    fn managed_entity_pages_keep_old_versions_and_release_owner(
        text in ".{1024,3072}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new()
            .run_until(shared_pages(text)));
    }
}

#[tokio::test]
async fn memory_query_preserves_not_durable_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let _writer =
                super::super::journal::install(&application, Journal::memory())
                    .await
                    .unwrap();
            let client = Client::new(application.clone());
            assert_eq!(
                client.view().await.unwrap(),
                Err(HistoryError::NotDurable)
            );
            assert_eq!(
                client
                    .active(
                        EntityView {
                            generation: 1,
                            sequence: 1,
                            next_id: 1,
                            binding: vec![],
                        },
                        ActiveKind::Run,
                        None,
                        budget(),
                    )
                    .await
                    .unwrap(),
                Err(HistoryError::NotDurable)
            );
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
