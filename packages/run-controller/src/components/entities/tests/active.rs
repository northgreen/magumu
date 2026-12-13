//! 当前根活动查询经过真实 core 服务，并保持原 owner 的关闭流程。
use super::*;
use crate::{ExecutionSubject, Run, RunState};

fn generating_run(id: u64) -> Run {
    Run {
        id,
        agent: 1,
        task: 3,
        subject: ExecutionSubject::Task(3),
        lease: 1,
        state: RunState::Generating,
        prompt: "小型活动查询夹具".into(),
        tools: vec![],
        text: "正文保持在实体页".into(),
        error: None,
        steps: 1,
        input_tokens: 0,
        output_tokens: 0,
        requests: vec![],
    }
}

fn assert_bytes(page: &ActivePage) {
    let bytes: usize = page
        .items
        .iter()
        .map(|item| serde_json::to_vec(item).unwrap().len())
        .sum();
    assert_eq!(page.bytes, bytes);
    assert!(bytes <= budget().bytes);
    assert!(page.items.len() <= budget().items);
}

async fn check_cursor_binding(
    client: &Client,
    view: &EntityView,
    original: &ActiveCursor,
) {
    let mut changed_key = original.clone();
    changed_key.after.owner = "999".into();
    let mut changed_kind = original.clone();
    changed_kind.kind = ActiveKind::Task;
    let mut changed_binding = original.clone();
    changed_binding.binding[0] ^= 1;
    for cursor in [changed_key, changed_kind, changed_binding] {
        assert_eq!(
            client
                .active(view.clone(), ActiveKind::Run, Some(cursor), budget(),)
                .await
                .unwrap(),
            Err(HistoryError::InvalidCursor)
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn managed_active_root_conflicts_rollback_and_owner_release() {
    tokio::task::LocalSet::new().run_until(active_root()).await;
}

async fn active_root() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("active.jsonl");
    let (journal, _) = Journal::open(&source).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let writer = super::super::super::journal::install(&application, journal)
        .await
        .unwrap();
    let mut snapshot = Snapshot {
        sequence: 1,
        next_id: 13,
        ..Snapshot::default()
    };
    snapshot.runs.insert(11, generating_run(11));
    snapshot.runs.insert(12, generating_run(12));
    writer.append(&snapshot).await.unwrap();
    let client = Client::new(application.clone());
    let view = client.view().await.unwrap().unwrap();
    let first = client
        .active(view.clone(), ActiveKind::Run, None, budget())
        .await
        .unwrap()
        .unwrap();
    assert_bytes(&first);
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].state.as_deref(), Some("Generating"));
    let cursor = first.next.clone().unwrap();
    check_cursor_binding(&client, &view, &cursor).await;

    snapshot.sequence += 1;
    for run in snapshot.runs.values_mut() {
        run.state = RunState::Completed;
    }
    // 在活动索引已更新、根版本待写入时注入失败，整个提交必须回滚。
    let faults =
        rusqlite::Connection::open(source.with_extension("sqlite")).unwrap();
    faults
        .execute_batch(
            "CREATE TRIGGER reject_active_root BEFORE INSERT ON root_versions
         BEGIN SELECT RAISE(ABORT,'injected root failure'); END;",
        )
        .unwrap();
    assert!(matches!(
        writer.append(&snapshot).await,
        Err(crate::Error::Io(_))
    ));
    assert_eq!(client.view().await.unwrap().unwrap(), view);
    let retained = client
        .active(view.clone(), ActiveKind::Run, None, budget())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained, first);
    let last = client
        .active(
            view.clone(),
            ActiveKind::Run,
            Some(cursor.clone()),
            budget(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_bytes(&last);
    assert_eq!(last.items.len(), 1);
    assert!(last.next.is_none());
    assert_ne!(last.items[0].key, first.items[0].key);
    faults
        .execute_batch("DROP TRIGGER reject_active_root;")
        .unwrap();
    drop(faults);

    writer.append(&snapshot).await.unwrap();
    for cursor in [None, Some(cursor)] {
        assert_eq!(
            client
                .active(view.clone(), ActiveKind::Run, cursor, budget(),)
                .await
                .unwrap(),
            Err(HistoryError::Conflict)
        );
    }
    let latest = client.view().await.unwrap().unwrap();
    let completed = client
        .active(latest.clone(), ActiveKind::Run, None, budget())
        .await
        .unwrap()
        .unwrap();
    assert_bytes(&completed);
    assert!(completed.items.is_empty());
    assert!(completed.next.is_none());
    assert_eq!(
        application.provider(INTERFACE).await.unwrap(),
        application
            .provider(super::super::super::journal::STORAGE)
            .await
            .unwrap()
    );
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    assert!(matches!(
        client
            .active(latest.clone(), ActiveKind::Run, None, budget(),)
            .await,
        Err(crate::Error::Protocol(_))
    ));
    let (reopened, restored) = Journal::open(&source).unwrap();
    assert!(
        restored
            .runs
            .values()
            .all(|run| run.state == RunState::Completed)
    );
    assert_eq!(reopened.entity_view().unwrap(), latest);
}
