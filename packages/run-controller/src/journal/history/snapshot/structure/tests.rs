use super::*;
use magumu_session_api::{ModelReplay, ProjectIdentity, SourcePart};

fn archive_source(
    history: &mut HistoryStore,
    id: u64,
    message: &Message,
) -> SourceRef {
    let source = SourceRef {
        project: ProjectIdentity { id: "local".into() },
        session: 8,
        message: id,
        part: SourcePart::Message,
        call: None,
        digest: magumu_context::digest(std::slice::from_ref(message)),
    };
    let tx = history.connection.transaction().unwrap();
    super::super::archive(&tx, &source, id, message, 4096, 2048, b"append")
        .unwrap();
    tx.commit().unwrap();
    source
}

fn view(history: &HistoryStore) -> FrozenView {
    history
        .latest(&HistoryScope {
            project: "local".into(),
            session: 8,
        })
        .unwrap()
}

#[test]
fn checkpoint_archive_persists_exact_structure_and_frozen_visibility() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("structure.sqlite");
    let open = || HistoryStore::open(&path, 4096, 2048, 128).unwrap();
    let mut history = open();
    let mut assistant = Message::text("assistant", "正文".repeat(65536));
    assistant.run = Some(42);
    assistant.calls = ["reused", "other", "reused"]
        .into_iter()
        .map(|id| ToolCall {
            id: id.into(),
            name: "test".into(),
            arguments: serde_json::json!({"argument": "original"}),
        })
        .collect();
    assistant.replay = Some(ModelReplay {
        domain: "exact-domain".into(),
        items: vec![],
        summary: vec![],
    });
    let source = archive_source(&mut history, 1, &assistant);
    let frozen = view(&history);
    let mut tool = Message::text("tool", "result");
    tool.call_id = Some("reused".into());
    let result = archive_source(&mut history, 2, &tool);
    history.tombstone("delete", &source, 1).unwrap();
    drop(history);

    let history = open();
    assert!(history.message_size(&frozen, source.message).unwrap() > 262144);
    let mut forged = source.clone();
    forged.digest ^= 1;
    assert_eq!(
        history.lookup_structure(&frozen, &forged),
        Err(HistoryError::Conflict)
    );
    assert_eq!(
        history.lookup_structure(&frozen, &result),
        Err(HistoryError::MissingSource)
    );
    assert_eq!(
        history.lookup_structure(&view(&history), &source),
        Err(HistoryError::SourceDeleted)
    );
    let facts = history
        .lookup_structure(&view(&history), &result)
        .unwrap()
        .unwrap();
    assert_eq!(facts.result_call_id.as_deref(), Some("reused"));
    assert_eq!(facts.replay_domain, None);
    assert!(facts.call_ids.is_empty());

    // Deny all reads of the body table for the rest of this test.
    history
        .connection
        .execute_batch("DROP TABLE chunks")
        .unwrap();
    let facts = history.lookup_structure(&frozen, &source).unwrap().unwrap();
    assert_eq!(facts.role, "assistant");
    assert_eq!(facts.run, Some(42));
    assert_eq!(facts.call_ids, ["reused", "other", "reused"]);
    assert_eq!(facts.replay_domain.as_deref(), Some("exact-domain"));
    history
        .connection
        .execute(
            "UPDATE messages SET structure=(SELECT structure FROM messages
         WHERE message=?2) WHERE message=?1",
            params![key(source.message), key(result.message)],
        )
        .unwrap();
    assert_eq!(
        history.lookup_structure(&frozen, &source),
        Err(HistoryError::StorageCorrupt)
    );
}

#[test]
fn v3_upgrade_distinguishes_legacy_and_over_budget_from_empty_facts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("legacy.sqlite");
    let open = || HistoryStore::open(&path, 4096, 2048, 128).unwrap();
    let mut history = open();
    let message = Message::text("user", "old original");
    let legacy = archive_source(&mut history, 1, &message);
    history.connection.execute_batch(
        "ALTER TABLE messages DROP COLUMN structure; PRAGMA user_version=3;",
    ).unwrap();
    drop(history);

    let mut history = open();
    let version: i64 = history
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 4);
    let frozen = view(&history);
    assert_eq!(history.lookup_structure(&frozen, &legacy), Ok(None));
    assert_eq!(
        history.message_size(&frozen, legacy.message),
        Ok(serde_json::to_vec(&message).unwrap().len() as u64)
    );
    let mut oversized = Message::text("assistant", "large call ID");
    oversized.calls.push(ToolCall {
        id: "x".repeat(4096),
        name: "test".into(),
        arguments: serde_json::Value::Null,
    });
    let over = archive_source(&mut history, 2, &oversized);
    assert_eq!(
        history.lookup_structure(&view(&history), &over),
        Err(HistoryError::BudgetExceeded)
    );
    assert!(
        history.message_size(&view(&history), over.message).unwrap() > 4096
    );
}

#[test]
fn structure_pages_preserve_frozen_ordinal_and_budget_without_bodies() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pages.sqlite");
    let mut history = HistoryStore::open(&path, 4096, 2048, 128).unwrap();
    let first = archive_source(&mut history, 1, &Message::text("user", "one"));
    let second =
        archive_source(&mut history, 2, &Message::text("assistant", "two"));
    let frozen = view(&history);
    archive_source(&mut history, 3, &Message::text("assistant", "new"));
    history.tombstone("delete", &first, 1).unwrap();
    history
        .connection
        .execute_batch("DROP TABLE chunks")
        .unwrap();
    let budget = PageBudget {
        items: 1,
        bytes: 4096,
    };
    let (items, next) = history.structure_page(&frozen, None, budget).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].metadata.source, first);
    assert_eq!(
        items[0].structure.as_ref().unwrap().projection_facts().role,
        "user"
    );
    let (items, end) = history
        .structure_page(&frozen, next.as_ref(), budget)
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].metadata.source, second);
    assert!(end.is_none());
    assert!(matches!(
        history.structure_page(&view(&history), next.as_ref(), budget),
        Err(HistoryError::InvalidCursor)
    ));
    let tiny = PageBudget { items: 1, bytes: 1 };
    assert!(matches!(
        history.structure_page(&frozen, None, tiny),
        Err(HistoryError::BudgetExceeded)
    ));
}
