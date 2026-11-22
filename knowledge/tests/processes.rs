mod common;
use common::*;
use next_knowledge::*;
use std::process::Command;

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
