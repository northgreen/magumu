use super::*;
use magumu_session_api::{Message, ProjectIdentity, SourcePart, SourceRef};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6))]
    #[test]
    fn bidirectional_windows_seek_tail_without_losing_frozen_order(
        count in 3u64..48,
        page_items in 1usize..8,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let mut history = store(&directory.path().join("window.sqlite"));
        let message = Message::text("user", "原始正文");
        let mut receipt = None;
        for ordinal in 0..count {
            receipt = Some(history.append(
                &format!("message-{ordinal}"), &source(ordinal),
                ordinal, 1, &message,
            ).unwrap());
        }
        let view = history.freeze(&receipt.unwrap()).unwrap();
        history.append("later", &source(count), count, 1, &message).unwrap();
        let budget = PageBudget { items: page_items, bytes: 8192 };
        for backwards in [false, true] {
            let mut anchor = None;
            let mut actual = Vec::new();
            loop {
                let page = history.window(
                    &view, anchor, backwards, budget,
                ).unwrap();
                prop_assert!(page.items.len() <= page_items);
                prop_assert!(page.bytes <= budget.bytes);
                prop_assert!(page.items.windows(2)
                    .all(|pair| pair[0].ordinal < pair[1].ordinal));
                let mut ordinals = page.items.iter()
                    .map(|item| item.ordinal).collect::<Vec<_>>();
                if backwards { ordinals.reverse(); }
                actual.extend(ordinals);
                let Some(next) = page.continuation else { break };
                prop_assert!(anchor != Some(next));
                anchor = Some(next);
            }
            let mut expected = (0..count).collect::<Vec<_>>();
            if backwards { expected.reverse(); }
            prop_assert_eq!(actual, expected);
        }
    }
}

#[test]
fn cold_provenance_window_verifies_source_ordinal_and_run_without_body() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cold-provenance.sqlite");
    let open = || HistoryStore::open(&path, 4096, 2048, 128).unwrap();
    let mut history = open();
    let first = source(1);
    history
        .append("first", &first, 0, 1, &Message::text("user", "first"))
        .unwrap();

    let mut message = Message::text("assistant", "x".repeat(1024 * 1024));
    let run = u64::MAX;
    message.run = Some(run);
    let mut target = source(7);
    target.digest = magumu_context::digest(std::slice::from_ref(&message));
    let ordinal: u64 = 2;
    let receipt = history
        .append("target", &target, ordinal, 1, &message)
        .unwrap();
    drop(message);
    drop(history);

    let history = open();
    let view = history.latest(&receipt.scope).unwrap();
    assert!(history.message_size(&view, target.message).unwrap() > 1024 * 1024);
    history
        .connection
        .execute("DELETE FROM chunks WHERE message=?1", [key(target.message)])
        .unwrap();
    assert_eq!(
        history.message_size(&view, target.message),
        Err(HistoryError::StorageCorrupt)
    );

    let budget = PageBudget {
        items: 1,
        bytes: 2048,
    };
    let page = history.window(&view, ordinal.checked_sub(1), false, budget);
    let page = page.unwrap();
    let [metadata] = page.items.as_slice() else {
        panic!("expected one metadata row for the archived source");
    };
    assert_eq!(metadata.source, target);
    assert_eq!(metadata.ordinal, ordinal);
    assert_eq!(metadata.presentation.as_ref().unwrap().run, Some(run));
    for address in [
        MetadataKey::Message(target.message),
        MetadataKey::Ordinal(ordinal),
    ] {
        let exact = history.lookup_metadata(&view, address).unwrap().unwrap();
        assert_eq!(exact.source, target);
        assert_eq!(exact.ordinal, ordinal);
        assert_eq!(exact.presentation.unwrap().run, Some(run));
    }
    assert!(
        history
            .lookup_metadata(&view, MetadataKey::Ordinal(1))
            .unwrap()
            .is_none()
    );

    let from_start = history.window(&view, None, false, budget).unwrap();
    assert_eq!(from_start.items[0].source, first);
    assert_eq!(from_start.items[0].ordinal, 0);
    let gap = history.window(&view, Some(0), false, budget).unwrap();
    assert_eq!(gap.items[0].ordinal, ordinal);
}

/// 大容量原文仅在显式验收时生成，避免日常门禁重复写入。
#[test]
#[ignore = "显式运行65MiB历史分页规模验收"]
fn archived_history_over_compute_limit_keeps_pages_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = HistoryStore::open(
        &directory.path().join("scale.sqlite"),
        4096,
        2048,
        128,
    )
    .unwrap();
    let message = Message::text("tool", "历史原文".repeat(87382));
    let mut receipt = None;
    for ordinal in 0..65 {
        receipt = Some(
            history
                .append(
                    &format!("scale-{ordinal}"),
                    &source(ordinal),
                    ordinal,
                    1,
                    &message,
                )
                .unwrap(),
        );
    }
    let archived = message.content.len() * 65;
    assert!(archived > 64 * 1024 * 1024);
    let view = history.freeze(&receipt.unwrap()).unwrap();
    let budget = PageBudget {
        items: 2,
        bytes: 8192,
    };
    let page = history
        .read(&view, 64, BodyField::Content, None, budget)
        .unwrap();
    assert!(!page.bytes.is_empty());
    assert!(page.bytes.len() <= budget.bytes);
    assert!(page.next.is_some());
    assert_eq!(page.bytes, message.content.as_bytes()[..page.bytes.len()]);
    let metadata = history
        .directory(
            &view,
            None,
            PageBudget {
                items: 2,
                bytes: 4096,
            },
        )
        .unwrap();
    assert_eq!(metadata.items.len(), 2);
    assert!(metadata.next.is_some());
    println!(
        "archived_body_bytes={archived} page_bytes={} metadata_items={}",
        page.bytes.len(),
        metadata.items.len(),
    );
}

fn source(message: u64) -> SourceRef {
    SourceRef {
        project: ProjectIdentity {
            id: "project".into(),
        },
        session: u64::MAX,
        message,
        part: SourcePart::Message,
        call: None,
        digest: u64::MAX,
    }
}

fn store(path: &Path) -> HistoryStore {
    HistoryStore::open(path, 64, 2048, 128).unwrap()
}

fn all_body(
    store: &HistoryStore,
    view: &FrozenView,
    message: u64,
    field: BodyField,
    budget: PageBudget,
) -> Vec<u8> {
    let mut cursor = None;
    let mut result = vec![];
    loop {
        let page = store
            .read(view, message, field, cursor.as_ref(), budget)
            .unwrap();
        assert!(page.bytes.len() <= budget.bytes);
        if field == BodyField::Content {
            std::str::from_utf8(&page.bytes).unwrap();
        }
        result.extend(page.bytes);
        cursor = page.next;
        if cursor.is_none() {
            return result;
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn unicode_append_read_reopen(
        content in prop::collection::vec(any::<char>(), 0..2048),
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        let message = Message::text("user", content.into_iter()
            .collect::<String>());
        let mut history = store(&path);
        let receipt = history.append("append", &source(u64::MAX), 0, 1,
            &message).unwrap();
        let view = history.freeze(&receipt).unwrap();
        let budget = PageBudget { items: 16, bytes: 1024 };
        let raw = all_body(&history, &view, u64::MAX, BodyField::Message,
            budget);
        prop_assert_eq!(history.message_size(&view, u64::MAX),
            Ok(raw.len() as u64));
        prop_assert_eq!(serde_json::from_slice::<Message>(&raw).unwrap(),
            message.clone());
        drop(history);
        let history = store(&path);
        prop_assert_eq!(history.receipt("append").unwrap(), Some(receipt));
        let body = all_body(&history, &view, u64::MAX, BodyField::Content,
            budget);
        prop_assert_eq!(body, message.content.into_bytes());
    }
}

#[test]
fn snapshots_and_directory_budgets() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let budget = PageBudget {
        items: 2,
        bytes: 2048,
    };
    let first_source = source(0);
    let first = history
        .append("a", &first_source, 0, 1, &Message::text("user", "原文"))
        .unwrap();
    let old = history.freeze(&first).unwrap();
    let second = history
        .append("b", &source(1), 1, 1, &Message::text("user", "新增"))
        .unwrap();
    let before_delete = history.freeze(&second).unwrap();
    let deletion = history.tombstone("d", &first_source, 1).unwrap();
    let current = history.freeze(&deletion).unwrap();
    for address in [MetadataKey::Message(0), MetadataKey::Ordinal(0)] {
        let item = history.lookup_metadata(&old, address).unwrap().unwrap();
        assert_eq!(item.source, first_source);
        assert!(
            history
                .lookup_metadata(&current, address)
                .unwrap()
                .is_none()
        );
    }
    assert!(
        history
            .lookup_metadata(&old, MetadataKey::Message(1))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        history.directory(&old, None, budget).unwrap().items.len(),
        1
    );
    assert_eq!(
        history
            .directory(&before_delete, None, budget)
            .unwrap()
            .items
            .len(),
        2
    );
    let visible = history.directory(&current, None, budget).unwrap();
    assert_eq!(visible.items.len(), 1);
    assert_eq!(visible.items[0].source.message, 1);
    assert_eq!(history.version(&old, 0).unwrap(), 1);
    let size = serde_json::to_vec(&Message::text("user", "原文"))
        .unwrap()
        .len() as u64;
    assert_eq!(history.message_size(&old, 0), Ok(size));
    assert_eq!(
        history.message_size(&old, 1),
        Err(HistoryError::MissingSource)
    );
    assert_eq!(
        history.message_size(&current, 0),
        Err(HistoryError::SourceDeleted)
    );
    assert_eq!(
        history.version(&current, 0),
        Err(HistoryError::SourceDeleted)
    );
    let body = all_body(&history, &old, 0, BodyField::Content, budget);
    assert_eq!(body, "原文".as_bytes());
    let one = history
        .directory(
            &before_delete,
            None,
            PageBudget {
                items: 1,
                bytes: 2048,
            },
        )
        .unwrap();
    let encoded_size = one.bytes;
    let by_bytes = history
        .directory(
            &before_delete,
            None,
            PageBudget {
                items: 100,
                bytes: encoded_size,
            },
        )
        .unwrap();
    assert_eq!(by_bytes.items.len(), 1);
    let next = history
        .directory(&before_delete, by_bytes.next.as_ref(), budget)
        .unwrap();
    assert_eq!(next.items[0].ordinal, 1);
    assert!(matches!(
        history.directory(
            &before_delete,
            None,
            PageBudget {
                items: 1,
                bytes: encoded_size - 1
            }
        ),
        Err(HistoryError::BudgetExceeded)
    ));
    assert!(matches!(
        history.directory(&current, one.next.as_ref(), budget),
        Err(HistoryError::InvalidCursor)
    ));
}

#[test]
fn transaction_retry_conflict_and_future_waterline() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let message = Message::text("user", "original");
    let receipt = history.append("a", &source(5), 8, 1, &message).unwrap();
    assert_eq!(
        history.append("a", &source(5), 8, 1, &message).unwrap(),
        receipt
    );
    assert_eq!(
        history.append(
            "a",
            &source(5),
            8,
            1,
            &Message::text("user", "changed")
        ),
        Err(HistoryError::Conflict)
    );
    assert_eq!(
        history.append("b", &source(5), 9, 1, &message),
        Err(HistoryError::Conflict)
    );
    assert_eq!(
        history.append("c", &source(6), 7, 1, &message),
        Err(HistoryError::Conflict)
    );
    assert_eq!(history.receipt("b").unwrap(), None);
    let mut future = receipt.clone();
    future.durable_waterline += 1;
    assert_eq!(history.freeze(&future), Err(HistoryError::NotDurable));
    let mut view = history.freeze(&receipt).unwrap();
    view.durable_waterline += 1;
    assert_eq!(history.version(&view, 5), Err(HistoryError::NotDurable));
    let deletion = history.tombstone("delete", &source(5), 1).unwrap();
    assert_eq!(
        history.tombstone("delete", &source(5), 1).unwrap(),
        deletion
    );
    assert_eq!(
        history.tombstone("delete", &source(5), 2),
        Err(HistoryError::Conflict)
    );
}

#[test]
fn full_unsigned_order_and_cross_scope_cursor() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let mut receipt = None;
    let ids = [0, i64::MAX as u64, i64::MAX as u64 + 1, u64::MAX];
    for (index, id) in ids.into_iter().enumerate() {
        receipt = Some(
            history
                .append(
                    &format!("a{index}"),
                    &source(id),
                    id,
                    1,
                    &Message::text("user", "正文".repeat(64)),
                )
                .unwrap(),
        );
    }
    let view = history.freeze(&receipt.unwrap()).unwrap();
    let budget = PageBudget {
        items: 1,
        bytes: 2048,
    };
    let mut cursor = None;
    let mut observed = vec![];
    loop {
        let page = history.directory(&view, cursor.as_ref(), budget).unwrap();
        observed.extend(page.items.iter().map(|item| item.source.message));
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(observed, ids);
    let mut another = source(0);
    another.session = 0;
    let receipt = history
        .append("other", &another, 0, 1, &Message::text("user", "別会話"))
        .unwrap();
    let other_view = history.freeze(&receipt).unwrap();
    let cursor = MetadataCursor {
        view: view.clone(),
        after_ordinal: 0,
    };
    assert!(matches!(
        history.directory(&other_view, Some(&cursor), budget),
        Err(HistoryError::InvalidCursor)
    ));
    let body = history
        .read(
            &view,
            0,
            BodyField::Message,
            None,
            PageBudget {
                items: 1,
                bytes: 64,
            },
        )
        .unwrap();
    assert!(body.next.is_some(), "此场景必须实际产生跨页游标");
    assert!(matches!(
        history.read(
            &other_view,
            0,
            BodyField::Message,
            body.next.as_ref(),
            budget
        ),
        Err(HistoryError::InvalidCursor)
    ));
}

#[test]
fn giant_grapheme_and_large_message_are_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let text = format!("a{}終", "\u{0301}".repeat(2048));
    let message = Message::text("user", text.repeat(32));
    let receipt = history.append("giant", &source(0), 0, 1, &message).unwrap();
    let view = history.freeze(&receipt).unwrap();
    assert!(matches!(
        history.read(
            &view,
            0,
            BodyField::Content,
            None,
            PageBudget {
                items: 2,
                bytes: 128
            }
        ),
        Err(HistoryError::BudgetExceeded)
    ));
    let body = all_body(
        &history,
        &view,
        0,
        BodyField::Content,
        PageBudget {
            items: 128,
            bytes: 8192,
        },
    );
    assert_eq!(body, message.content.as_bytes());
    let largest: usize = history
        .connection
        .query_row("SELECT max(length(data)) FROM chunks", [], |row| row.get(0))
        .unwrap();
    assert!(largest <= 64);
}

#[test]
fn version_readonly_full_and_sql_error_types() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let mut history = store(&path);
    history
        .connection
        .pragma_update(None, "query_only", true)
        .unwrap();
    assert_eq!(
        history.append(
            "readonly",
            &source(0),
            0,
            1,
            &Message::text("user", "x")
        ),
        Err(HistoryError::StorageReadOnly)
    );
    history
        .connection
        .pragma_update(None, "query_only", false)
        .unwrap();
    let pages: i64 = history
        .connection
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .unwrap();
    history
        .connection
        .pragma_update(None, "max_page_count", pages)
        .unwrap();
    assert_eq!(
        history.append(
            "full",
            &source(0),
            0,
            1,
            &Message::text("user", "x".repeat(64 * 1024))
        ),
        Err(HistoryError::StorageFull)
    );
    assert_eq!(history.receipt("full").unwrap(), None);
    history
        .connection
        .pragma_update(None, "user_version", 99)
        .unwrap();
    drop(history);
    assert!(matches!(
        HistoryStore::open(&path, 64, 2048, 128),
        Err(HistoryError::UnsupportedStorageVersion(99))
    ));
    for (code, expected) in [
        (rusqlite::ffi::SQLITE_FULL, HistoryError::StorageFull),
        (
            rusqlite::ffi::SQLITE_READONLY,
            HistoryError::StorageReadOnly,
        ),
        (rusqlite::ffi::SQLITE_CORRUPT, HistoryError::StorageCorrupt),
        (rusqlite::ffi::SQLITE_NOTADB, HistoryError::StorageCorrupt),
    ] {
        let error = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        );
        assert_eq!(sql_error(error), expected);
    }
}

#[test]
fn oversized_source_is_rejected_before_commit() {
    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let mut reference = source(0);
    reference.project.id = "p".repeat(4096);
    assert_eq!(
        history.append(
            "large-metadata",
            &reference,
            0,
            1,
            &Message::text("user", "text")
        ),
        Err(HistoryError::BudgetExceeded)
    );
    assert_eq!(history.receipt("large-metadata").unwrap(), None);
}

#[test]
fn complete_source_and_tool_message_roundtrip() {
    use magumu_session_api::{SourceCall, ToolCall};

    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("history.sqlite"));
    let mut reference = source(u64::MAX);
    reference.part = SourcePart::Call { slot: 0 };
    reference.call = Some(SourceCall {
        owner: u64::MAX,
        slot: 0,
        provider_id: "原始调用身份".into(),
    });
    let mut message = Message::text("assistant", "完整原文\r\n\u{0000}");
    message.run = Some(u64::MAX);
    message.recorded_at_ms = Some(u64::MAX);
    message.calls.push(ToolCall {
        id: "原始调用身份".into(),
        name: "tool".into(),
        arguments: serde_json::json!({ "原始参数": [1, "文字"] }),
    });
    let receipt = history
        .append("complete", &reference, u64::MAX, u64::MAX, &message)
        .unwrap();
    let view = history.freeze(&receipt).unwrap();
    let budget = PageBudget {
        items: 32,
        bytes: 2048,
    };
    let page = history.directory(&view, None, budget).unwrap();
    assert_eq!(page.items[0].source, reference);
    assert_eq!(page.items[0].entity_version, u64::MAX);
    let bytes = all_body(&history, &view, u64::MAX, BodyField::Message, budget);
    assert_eq!(serde_json::from_slice::<Message>(&bytes).unwrap(), message);
}

fn rewrite_schema_table(
    connection: &Connection,
    table: &str,
    original: &str,
    replacement: &str,
) {
    let sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name=?1 AND type='table'",
            [table],
            |row| row.get(0),
        )
        .unwrap();
    assert!(sql.contains(original));
    connection
        .pragma_update(None, "foreign_keys", false)
        .unwrap();
    connection
        .execute_batch(&format!("DROP TABLE {table}"))
        .unwrap();
    connection
        .execute_batch(&sql.replace(original, replacement))
        .unwrap();
}

#[test]
fn supported_version_rejects_each_missing_table_on_open() {
    for table in [
        "history_identity",
        "commits",
        "messages",
        "tombstones",
        "chunks",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        drop(store(&path));
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        connection
            .execute_batch(&format!("DROP TABLE {table}"))
            .unwrap();
        drop(connection);
        assert!(
            matches!(
                HistoryStore::open(&path, 64, 2048, 128),
                Err(HistoryError::StorageCorrupt)
            ),
            "missing table {table}"
        );
    }
}

#[test]
fn column_collation_must_match_even_when_index_remains_binary() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    drop(store(&path));
    let connection = Connection::open(&path).unwrap();
    rewrite_schema_table(
        &connection,
        "chunks",
        "project TEXT NOT NULL",
        "project TEXT COLLATE NOCASE NOT NULL",
    );
    rewrite_schema_table(
        &connection,
        "chunks",
        "PRIMARY KEY(project,session,message,field,chunk)",
        "PRIMARY KEY(project COLLATE BINARY,session,message,field,chunk)",
    );
    drop(connection);
    assert!(matches!(
        HistoryStore::open(&path, 64, 2048, 128),
        Err(HistoryError::StorageCorrupt),
    ));
}

#[cfg(unix)]
#[test]
fn newly_created_database_and_sidecars_keep_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let mut history = store(&path);
    history
        .append(
            "private",
            &source(0),
            0,
            1,
            &Message::text("user", "private"),
        )
        .unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let file = directory.path().join(format!("history.sqlite{suffix}"));
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{suffix}");
    }
}

#[test]
fn supported_version_rejects_missing_fields_on_open() {
    for (table, column) in [
        ("history_identity", "identity"),
        ("commits", "fingerprint"),
        ("messages", "source"),
        ("tombstones", "version"),
        ("chunks", "ends"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        drop(store(&path));
        let connection = Connection::open(&path).unwrap();
        // 改名保留其余约束，单独验证必要字段缺失的检测。
        connection
            .execute_batch(&format!(
                "ALTER TABLE {table} RENAME COLUMN {column} TO unexpected"
            ))
            .unwrap();
        drop(connection);
        assert!(
            matches!(
                HistoryStore::open(&path, 64, 2048, 128),
                Err(HistoryError::StorageCorrupt)
            ),
            "missing {table}.{column}"
        );
    }
}

#[test]
fn supported_version_rejects_missing_primary_and_unique_keys() {
    for (table, original, replacement) in [
        ("commits", "PRIMARY KEY AUTOINCREMENT", ""),
        ("commits", "txid TEXT NOT NULL UNIQUE", "txid TEXT NOT NULL"),
        ("messages", "PRIMARY KEY(project,session,message),", ""),
        (
            "messages",
            ",\n           UNIQUE(project,session,ordinal)",
            "",
        ),
        ("tombstones", "PRIMARY KEY(project,session,message),", ""),
        (
            "chunks",
            "PRIMARY KEY(project,session,message,field,chunk),",
            "",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.sqlite");
        drop(store(&path));
        let connection = Connection::open(&path).unwrap();
        rewrite_schema_table(&connection, table, original, replacement);
        drop(connection);
        assert!(
            matches!(
                HistoryStore::open(&path, 64, 2048, 128),
                Err(HistoryError::StorageCorrupt)
            ),
            "missing {table} {original}"
        );
    }
}

#[test]
fn schema_validation_accepts_equivalent_sql_and_index_names() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    drop(store(&path));
    let connection = Connection::open(&path).unwrap();
    connection
        .pragma_update(None, "foreign_keys", false)
        .unwrap();
    connection
        .execute_batch(
            "DROP TABLE messages;
         create table \"messages\" (
           \"project\" text not null, \"session\" blob not null,
           \"message\" blob not null check(length(message)=8),
           \"ordinal\" blob not null check(length(ordinal)=8),
           \"version\" blob not null check(length(version)=8),
           \"created\" integer not null references commits(seq),
           \"source\" blob not null,
           \"structure\" blob,
           unique(project,session,ordinal),
           primary key(project,session,message));",
        )
        .unwrap();
    drop(connection);
    let mut history = store(&path);
    let receipt = history
        .append(
            "equivalent",
            &source(1),
            0,
            1,
            &Message::text("user", "原文"),
        )
        .unwrap();
    assert_eq!(
        history.version(&history.freeze(&receipt).unwrap(), 1),
        Ok(1)
    );
}

#[test]
fn memory_and_temporary_databases_cannot_issue_durable_receipts() {
    for path in [Path::new(":memory:"), Path::new("")] {
        assert!(matches!(HistoryStore::open(path, 64, 2048, 128),
            Err(HistoryError::Io(message)) if message.contains("WAL")));
        let connection = Connection::open(path).unwrap();
        assert!(matches!(schema::initialize(&connection, 128),
            Err(HistoryError::Io(message)) if message.contains("WAL")));
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let tables: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!((version, tables), (0, 0));
    }
}

#[test]
fn file_database_confirms_wal_and_full_on_create_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    for _ in 0..2 {
        let history = store(&path);
        let mode: String = history
            .connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = history
            .connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        assert_eq!(synchronous, 2);
    }
}

#[test]
fn unknown_version_keeps_original_pragmas_and_schema() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("future.sqlite");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "PRAGMA journal_mode=DELETE;
         PRAGMA synchronous=NORMAL;
         PRAGMA user_version=99;
         CREATE TABLE future_version(value TEXT);
         INSERT INTO future_version VALUES('preserved');",
        )
        .unwrap();
    assert_eq!(
        schema::initialize(&connection, 128),
        Err(HistoryError::UnsupportedStorageVersion(99))
    );
    let mode: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    let synchronous: i64 = connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    let value: String = connection
        .query_row("SELECT value FROM future_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        (mode.as_str(), synchronous, value.as_str()),
        ("delete", 1, "preserved")
    );
}

#[test]
fn reverse_content_keeps_offsets_and_graphemes_after_legacy_upgrade() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let mut history = store(&path);
    let prefix = "🦀".repeat(33);
    let giant = format!("e{}", "\u{301}".repeat(70));
    // The giant grapheme splits into 63 + 64 + 14 bytes. Fill its last
    // chunk so the final text starts on a separate chunk.
    let giant_page = format!("{giant}{}", "a".repeat(50));
    let text = format!("{prefix}{giant_page}终点");
    let receipt = history
        .append("reverse", &source(0), 0, 1, &Message::text("user", &text))
        .unwrap();
    let view = history.freeze(&receipt).unwrap();
    history
        .connection
        .execute_batch(
            "ALTER TABLE chunks DROP COLUMN byte_offset;
         ALTER TABLE messages DROP COLUMN structure;
         PRAGMA user_version=1;",
        )
        .unwrap();
    drop(history);

    let history = store(&path);
    let serialized = serde_json::to_vec(&Message::text("user", &text)).unwrap();
    assert_eq!(history.message_size(&view, 0), Ok(serialized.len() as u64));
    let single = PageBudget {
        items: 1,
        bytes: 256,
    };
    let tail = history.read_content_before(&view, 0, None, single).unwrap();
    assert_eq!(tail.bytes, "终点".as_bytes());
    assert_eq!(tail.start_byte as usize, prefix.len() + giant_page.len());
    assert!(tail.next.is_none());
    for (bound, budget, expected) in [
        (tail.start_chunk, single, HistoryError::BudgetExceeded),
        (tail.start_chunk - 1, single, HistoryError::InvalidCursor),
        (u64::MAX, single, HistoryError::InvalidCursor),
        (
            0,
            PageBudget {
                items: 0,
                bytes: 256,
            },
            HistoryError::InvalidBudget,
        ),
    ] {
        assert_eq!(
            history
                .read_content_before(&view, 0, Some(bound), budget)
                .unwrap_err(),
            expected,
        );
    }
    let previous = history
        .read_content_before(
            &view,
            0,
            Some(tail.start_chunk),
            PageBudget {
                items: 3,
                bytes: 256,
            },
        )
        .unwrap();
    assert_eq!(previous.bytes, giant_page.as_bytes());
    assert_eq!(previous.start_byte as usize, prefix.len());
    let next = previous.next.unwrap();
    assert_eq!(next.next_chunk, tail.start_chunk);
    let forward = history
        .read(&view, 0, BodyField::Content, Some(&next), single)
        .unwrap();
    assert_eq!(forward.bytes, tail.bytes);
}

#[test]
fn message_size_backfills_version_two_and_rejects_invalid_tail() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.sqlite");
    let mut history = store(&path);
    let message = Message::text("user", "🦀\n\"".repeat(20));
    let receipt = history.append("size", &source(0), 0, 1, &message).unwrap();
    let view = history.freeze(&receipt).unwrap();
    history
        .connection
        .execute_batch(
            "UPDATE chunks SET byte_offset=0 WHERE field=0;
          ALTER TABLE messages DROP COLUMN structure;
         PRAGMA user_version=2;",
        )
        .unwrap();
    drop(history);

    let history = store(&path);
    let expected = serde_json::to_vec(&message).unwrap().len() as u64;
    assert_eq!(history.message_size(&view, 0), Ok(expected));
    let mut forged = view.clone();
    forged.binding[0] ^= 1;
    assert_eq!(
        history.message_size(&forged, 0),
        Err(HistoryError::InvalidCursor)
    );
    history
        .connection
        .execute(
            "UPDATE chunks SET ends=0 WHERE field=0
         AND chunk=(SELECT max(chunk) FROM chunks WHERE field=0)",
            [],
        )
        .unwrap();
    assert_eq!(
        history.message_size(&view, 0),
        Err(HistoryError::StorageCorrupt)
    );
    history
        .connection
        .execute("DELETE FROM chunks WHERE field=0", [])
        .unwrap();
    assert_eq!(
        history.message_size(&view, 0),
        Err(HistoryError::StorageCorrupt)
    );
}

#[test]
fn frozen_bulk_read_bounds_pages_and_rejects_gaps_and_tombstones() {
    use magumu_session_api::SourceEntry;

    let directory = tempfile::tempdir().unwrap();
    let mut history = store(&directory.path().join("bulk.sqlite"));
    let message = Message::text("user", "原始正文🦀".repeat(20));
    let size = serde_json::to_vec(&message).unwrap().len();
    let mut sources = Vec::new();
    let mut views = Vec::new();
    for ordinal in 0..3 {
        let mut reference = source(ordinal + 1);
        reference.digest =
            magumu_context::digest(std::slice::from_ref(&message));
        let receipt = history
            .append(
                &format!("bulk-{ordinal}"),
                &reference,
                ordinal,
                1,
                &message,
            )
            .unwrap();
        views.push(history.freeze(&receipt).unwrap());
        sources.push(SourceEntry {
            reference,
            ordinal: ordinal as usize,
        });
    }
    let frozen = &views[1];
    let read = |history: &HistoryStore, view, sources, bytes| {
        history.read_messages(view, sources, bytes)
    };
    let page = read(&history, frozen, sources[..2].to_vec(), size * 2).unwrap();
    assert_eq!(page.start, 0);
    assert_eq!(page.sources, sources[..2]);
    assert_eq!(page.messages, vec![message.clone(), message]);
    let short =
        read(&history, frozen, sources[..2].to_vec(), size * 2 - 1).unwrap();
    assert_eq!(short.sources, sources[..1]);
    assert!(matches!(
        read(&history, frozen, sources[..2].to_vec(), size - 1),
        Err(HistoryError::BudgetExceeded)
    ));
    assert!(matches!(
        read(&history, frozen, sources.clone(), size * 3),
        Err(HistoryError::MissingSource)
    ));
    assert!(matches!(
        read(
            &history,
            &views[2],
            vec![sources[0].clone(), sources[2].clone()],
            size * 3
        ),
        Err(HistoryError::InvalidCursor)
    ));
    let mut forged = sources[0].clone();
    forged.reference.digest ^= 1;
    assert!(matches!(
        read(&history, frozen, vec![forged], size),
        Err(HistoryError::InvalidCursor)
    ));
    let receipt = history
        .tombstone("bulk-delete", &sources[1].reference, 1)
        .unwrap();
    let deleted = history.freeze(&receipt).unwrap();
    assert!(matches!(
        read(&history, &deleted, sources[..2].to_vec(), size * 2),
        Err(HistoryError::SourceDeleted)
    ));
    assert_eq!(
        read(&history, frozen, sources[..2].to_vec(), size * 2)
            .unwrap()
            .sources,
        sources[..2]
    );
}
