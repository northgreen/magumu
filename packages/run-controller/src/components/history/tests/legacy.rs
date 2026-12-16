use super::*;
use crate::{
    Agent, AgentSettings, DemoModel, Model, Tools, start_in_application,
};
use std::collections::BTreeMap;
use std::path::Path;

const BUDGET: PageBudget = PageBudget {
    items: 3,
    bytes: 4096,
};

#[tokio::test]
async fn authorized_legacy_windows_bind_headers_and_preserve_paging() {
    tokio::task::LocalSet::new()
        .run_until(legacy_windows())
        .await;
}

async fn legacy_windows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("legacy.jsonl");
    let config = AgentSettings::demo();
    seed(&path, &config);
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let started = start_in_application(
        app.clone(),
        config,
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .unwrap();
    started.runtime.durable_snapshot().await.unwrap();
    let authorized = history_access::Client::new(app.clone());
    let view = authorized.latest(1).await.unwrap().unwrap();
    let raw = Client::new(app.clone())
        .window(view.history.clone(), None, false, BUDGET)
        .await
        .unwrap()
        .unwrap();
    assert!(raw.items[0].presentation.is_none());
    assert!(raw.items[1].presentation.is_none());
    assert!(raw.items[2].presentation.is_some());
    let full = authorized
        .window(&view, None, false, BUDGET)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(full.items.len(), raw.items.len());
    for (durable, enriched) in raw.items.iter().zip(&full.items) {
        assert_eq!(durable.source, enriched.source);
        assert_eq!(durable.ordinal, enriched.ordinal);
        assert_eq!(durable.entity_version, enriched.entity_version);
        assert_eq!(durable.created_at, enriched.created_at);
    }
    let first = full.items[0].presentation.as_ref().unwrap();
    assert_eq!(first.role, "é".repeat(32));
    assert_eq!(first.call_id, None);
    assert_eq!(first.run, Some(7));
    assert_eq!(
        full.items[1].presentation.as_ref().unwrap().role,
        "assistant"
    );
    assert_eq!(
        full.bytes,
        full.items.iter().map(encoded_size).sum::<usize>()
    );
    assert_eq!(encoded_size(&full.items[2]), encoded_size(&raw.items[2]));
    verify_pages(&authorized, &view, &full).await;
    app.shutdown().await.unwrap();
}

async fn verify_pages(
    client: &history_access::Client,
    view: &history_access::ReadView,
    full: &MetadataWindow,
) {
    let first = encoded_size(&full.items[0]);
    let budget = PageBudget {
        bytes: first - 1,
        ..BUDGET
    };
    assert!(matches!(
        client.window(view, None, false, budget).await,
        Ok(Err(HistoryError::BudgetExceeded))
    ));
    let budget = PageBudget {
        bytes: first,
        ..BUDGET
    };
    for backwards in [false, true] {
        let mut items = Vec::new();
        let mut anchor = None;
        loop {
            let page = client
                .window(view, anchor, backwards, budget)
                .await
                .unwrap()
                .unwrap();
            assert!(page.bytes <= budget.bytes);
            if backwards {
                items.splice(..0, page.items);
            } else {
                items.extend(page.items);
            }
            let Some(next) = page.continuation else { break };
            assert_ne!(anchor, Some(next));
            anchor = Some(next);
        }
        assert_eq!(
            items.iter().map(|item| item.ordinal).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }
}

fn encoded_size(item: &MessageMetadata) -> usize {
    serde_json::to_vec(item).unwrap().len()
}

fn seed(path: &Path, config: &AgentSettings) {
    let mut snapshot = snapshot(&"legacy body 🦀".repeat(65536));
    let session = snapshot.sessions.get_mut(&7).unwrap();
    session.messages[0].role = "é".repeat(32);
    session.messages[0].run = Some(7);
    session.messages.extend([
        Message::text("assistant", "legacy null header"),
        Message::text("user", "current header"),
    ]);
    session.recovery.sources.clear();
    magumu_context::synchronize(session).unwrap();
    snapshot.next_id = 8;
    snapshot.agents.insert(
        1,
        Agent {
            id: 1,
            name: "legacy".into(),
            role: config.roles[0].name.clone(),
            model: "demo".into(),
            workspace: path.parent().unwrap().to_path_buf(),
            session: 7,
            backend: None,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: false,
        },
    );
    let (mut journal, _) = Journal::open(path).unwrap();
    journal.append(&snapshot).unwrap();
    drop(journal);
    let connection =
        rusqlite::Connection::open(path.with_extension("sqlite")).unwrap();
    for (ordinal, source) in snapshot.sessions[&7].recovery.sources[..2]
        .iter()
        .enumerate()
    {
        let mut stored = serde_json::to_value(&source.reference).unwrap();
        if ordinal == 1 {
            stored["presentation"] = serde_json::Value::Null;
        }
        assert_eq!(
            connection
                .execute(
                    "UPDATE messages SET source=?1 WHERE ordinal=?2",
                    rusqlite::params![
                        serde_json::to_vec(&stored).unwrap(),
                        (ordinal as u64).to_be_bytes()
                    ],
                )
                .unwrap(),
            1
        );
    }
}
