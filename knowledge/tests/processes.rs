mod common;
use common::*;
use magumu_knowledge::*;
use std::process::Command;

#[test]
fn live_inventory_observes_committed_sources_from_another_process() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db");
    let (reader, _) = store(&path);
    let mut cursor = reader.original_metadata_since(0).unwrap().0;
    for message in ["first", "second"] {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "inventory_child", "--ignored", "--nocapture"])
            .env("KNOWLEDGE_TEST_DATABASE", &path)
            .env("KNOWLEDGE_TEST_MESSAGE", message)
            .status()
            .unwrap();
        assert!(status.success());
        let (next, metadata) = reader.original_metadata_since(cursor).unwrap();
        assert!(next > cursor);
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0].source.message, message);
        assert!(metadata[0].payload.is_empty());
        assert!(metadata[0].search_text.is_empty());
        cursor = next;
        assert!(reader.original_metadata_since(cursor).unwrap().1.is_empty());
    }
}

#[test]
#[ignore = "仅由父进程传入临时数据库运行"]
fn inventory_child() {
    let path = std::env::var_os("KNOWLEDGE_TEST_DATABASE").unwrap();
    let (writer, _) = store(std::path::Path::new(&path));
    let mut source = source();
    source.message = std::env::var("KNOWLEDGE_TEST_MESSAGE").unwrap();
    writer
        .index_original(&Original {
            source,
            payload: "正文不进入增量元数据".into(),
            search_text: "独立进程".into(),
            owner: "child".into(),
            task: None,
            dependencies: vec![],
        })
        .unwrap();
}

#[test]
fn two_processes_only_current_generation_can_publish() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (store, _) = store(&path);
    let first = store.acquire_lease("verify", "parent", 100, 30).unwrap();
    let binary = std::env::current_exe().unwrap();
    let blocked = Command::new(&binary)
        .args(["--exact", "lease_child", "--ignored", "--nocapture"])
        .env("KNOWLEDGE_TEST_DATABASE", &path)
        .env("KNOWLEDGE_TEST_TIME", "100")
        .status()
        .unwrap();
    assert!(blocked.success());
    let winner = Command::new(&binary)
        .args(["--exact", "lease_child", "--ignored", "--nocapture"])
        .env("KNOWLEDGE_TEST_DATABASE", &path)
        .env("KNOWLEDGE_TEST_TIME", "131")
        .status()
        .unwrap();
    assert!(winner.success());
    assert_eq!(store.heartbeat(&first, 132, 30), Err(Error::LeaseLost));
    let stale = Publication {
        lease: first,
        sources: Vec::new(),
        actions: Vec::new(),
        usage: Usage {
            input_tokens: 0,
            output_tokens: 0,
        },
        reserved_tokens: 0,
        reserved_money_micros: 0,
    };
    assert_eq!(
        store.publish("reader", JobKind::Verify, stale, 132),
        Err(Error::LeaseLost)
    );
    let publications = store.publications("reader").unwrap();
    assert_eq!(publications.len(), 1);
    assert_eq!(publications[0].lease.holder, "child");
    assert_eq!(publications[0].lease.generation, 2);
}

#[test]
#[ignore = "仅由父进程传入临时数据库运行"]
fn lease_child() {
    let path = std::env::var_os("KNOWLEDGE_TEST_DATABASE").unwrap();
    let now: u64 = std::env::var("KNOWLEDGE_TEST_TIME")
        .unwrap()
        .parse()
        .unwrap();
    let (store, _) = store(std::path::Path::new(&path));
    let lease = store.acquire_lease("verify", "child", now, 30);
    if now == 100 {
        assert!(matches!(lease, Err(Error::LeaseLost)));
        return;
    }
    let publication = Publication {
        lease: lease.unwrap(),
        sources: Vec::new(),
        actions: Vec::new(),
        usage: Usage {
            input_tokens: 0,
            output_tokens: 0,
        },
        reserved_tokens: 0,
        reserved_money_micros: 0,
    };
    store
        .publish("reader", JobKind::Verify, publication, now)
        .unwrap();
}
