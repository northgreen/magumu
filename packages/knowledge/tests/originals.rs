//! 原文索引的迁移、授权、血缘遗忘与Unicode分页所需稳定存储。
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};
struct Authority(Cell<bool>);
impl SourceAuthority for Authority {
    fn permits(&self, _: &str, _: &SourceRef) -> bool {
        self.0.get()
    }
}
fn project() -> ProjectIdentity {
    ProjectIdentity {
        repository: "repository".into(),
        scope: "repository".into(),
    }
}
fn source(message: u64) -> SourceRef {
    SourceRef {
        project: project(),
        session: "stable-session".into(),
        message: message.to_string(),
        part: Some("message".into()),
        call: None,
        revision: 1,
        digest: format!("digest-{message}"),
    }
}
fn original(message: u64, dependencies: Vec<SourceRef>) -> Original {
    Original {
        source: source(message),
        dependencies,
        payload: format!("精确原文🙂{message}"),
        search_text: "中文子字符串_PRIVATE_SENTINEL".into(),
        owner: "owner".into(),
        task: None,
    }
}
#[test]
fn archive_source_selection_precedes_pagination_and_does_not_leak_revoked_commits()
 {
    let authority = Rc::new(Authority(Cell::new(true)));
    let store = KnowledgeStore::open(
        std::path::Path::new(":memory:"),
        project(),
        authority.clone(),
    )
    .unwrap();
    for n in 1..40 {
        store.index_original(&original(n, vec![])).unwrap();
    }
    let mut commit = original(100, vec![]);
    commit.source.session = "git_commit".into();
    store.index_original(&commit).unwrap();
    let hits = store
        .search_originals_selected(
            "reader",
            "子字符串",
            1,
            &[],
            Some(ArchiveKind::GitCommit),
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, commit.source);
    let messages = store
        .search_originals_selected(
            "reader",
            "子字符串",
            3,
            &[],
            Some(ArchiveKind::Message),
        )
        .unwrap();
    assert_eq!(messages.len(), 3);
    assert!(
        messages
            .iter()
            .all(|hit| hit.source.session != "git_commit")
    );
    authority.0.set(false);
    assert!(
        store
            .search_originals_selected(
                "reader",
                "子字符串",
                1,
                &[],
                Some(ArchiveKind::GitCommit)
            )
            .unwrap()
            .is_empty()
    );
}
#[test]
fn source_descendants_are_tombstoned_atomically_and_cannot_reindex_after_restart()
 {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("knowledge.sqlite3");
    let authority = Rc::new(Authority(Cell::new(true)));
    let store =
        KnowledgeStore::open(&path, project(), authority.clone()).unwrap();
    let root = original(901, vec![]);
    let recovered = original(902, vec![source(901)]);
    let derived = original(903, vec![source(902)]);
    for original in [&root, &recovered, &derived] {
        store.index_original(original).unwrap();
        store.check_original("reader", &original.source).unwrap();
    }
    assert_eq!(
        store
            .search_originals("reader", "子字符串", 10)
            .unwrap()
            .len(),
        3
    );
    assert!(
        store
            .original_metadata()
            .unwrap()
            .iter()
            .all(|original| original.payload.is_empty())
    );
    authority.0.set(false);
    assert!(
        store
            .search_originals("reader", "PRIVATE_SENTINEL", 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.original("reader", &source(901)).unwrap_err(),
        Error::Denied
    );
    assert_eq!(
        store.check_original("reader", &source(901)),
        Err(Error::Denied)
    );
    authority.0.set(true);
    let memory = store
        .write(
            "reader",
            Draft {
                kind: EntryKind::Memory(Category::Architecture),
                content: "来自恢复副本的事实".into(),
                sources: vec![source(903)],
            },
        )
        .unwrap();
    store.delete_source("reader", &source(901)).unwrap();
    for original in [&root, &recovered, &derived] {
        assert_eq!(
            store.original("reader", &original.source).unwrap_err(),
            Error::DeletedSource
        );
        assert_eq!(
            store.check_original("reader", &original.source),
            Err(Error::DeletedSource),
        );
        assert_eq!(store.index_original(original), Err(Error::DeletedSource));
    }
    assert_eq!(store.get("reader", memory.id), Err(Error::NotFound));
    drop(store);
    let store = KnowledgeStore::open(&path, project(), authority).unwrap();
    assert!(store.original_metadata().unwrap().is_empty());
    assert_eq!(store.index_original(&derived), Err(Error::DeletedSource));
    let future = original(904, vec![source(901)]);
    assert_eq!(store.index_original(&future), Err(Error::DeletedSource));
    assert!(store.source_deleted(&future.source).unwrap());
    let revisionless = original(904, vec![]);
    assert_eq!(
        store.index_original(&revisionless),
        Err(Error::DeletedSource)
    );
    assert!(
        store
            .search_originals("reader", "PRIVATE_SENTINEL", 10)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn schema_one_migration_keeps_fact_identity_revision_and_original_indexes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("knowledge.sqlite3");
    let authority = Rc::new(Authority(Cell::new(true)));
    let store =
        KnowledgeStore::open(&path, project(), authority.clone()).unwrap();
    let entry = store
        .write(
            "reader",
            Draft {
                kind: EntryKind::Memory(Category::Constraints),
                content: "旧schema事实".into(),
                sources: vec![source(901)],
            },
        )
        .unwrap();
    drop(store);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch(
        "DROP TABLE originals; DROP TABLE original_fts; \
        DROP TABLE original_dependencies; DROP TABLE maintenance_usage; PRAGMA user_version=1;",
    )
    .unwrap();
    drop(raw);
    let store = KnowledgeStore::open(&path, project(), authority).unwrap();
    assert_eq!(store.get("reader", entry.id).unwrap(), entry);
    store.index_original(&original(901, vec![])).unwrap();
    assert_eq!(
        store.original("reader", &source(901)).unwrap().payload,
        "精确原文🙂901"
    );
    let raw = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        raw.pragma_query_value(None, "user_version", |row| row
            .get::<_, u64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn existing_schema_three_backfills_incremental_inventory_without_payloads() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let authority = Rc::new(Authority(Cell::new(true)));
    let store =
        KnowledgeStore::open(&path, project(), authority.clone()).unwrap();
    store.index_original(&original(901, vec![])).unwrap();
    drop(store);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch("DROP TABLE original_events;").unwrap();
    drop(raw);
    let store = KnowledgeStore::open(&path, project(), authority).unwrap();
    let (cursor, metadata) = store.original_metadata_since(0).unwrap();
    assert!(cursor > 0);
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].source, source(901));
    assert!(metadata[0].payload.is_empty());
    assert!(metadata[0].search_text.is_empty());
    assert!(store.original_metadata_since(cursor).unwrap().1.is_empty());
}

#[test]
fn metadata_check_enforces_dependency_authority_and_exact_identity() {
    struct DenyParent;

    impl SourceAuthority for DenyParent {
        fn permits(&self, _: &str, source: &SourceRef) -> bool {
            source.message != "1"
        }
    }

    let store = KnowledgeStore::open(
        std::path::Path::new(":memory:"),
        project(),
        Rc::new(DenyParent),
    )
    .unwrap();
    store.index_original(&original(1, vec![])).unwrap();
    store.index_original(&original(2, vec![source(1)])).unwrap();
    store.index_original(&original(3, vec![])).unwrap();

    for (reference, expected) in [
        (source(2), Error::Denied),
        (source(4), Error::NotFound),
        (
            SourceRef {
                digest: "different".into(),
                ..source(3)
            },
            Error::Conflict,
        ),
    ] {
        assert_eq!(
            store.check_original("reader", &reference),
            Err(expected.clone())
        );
        assert_eq!(store.original("reader", &reference).unwrap_err(), expected);
    }
}
