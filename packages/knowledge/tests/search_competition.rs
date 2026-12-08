//! 两个真实维护进程与两个检索连接同时竞争临时库，采样尾延迟和索引占用。
mod common;
use common::*;
use magumu_knowledge::*;
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

#[test]
fn two_process_maintenance_and_two_session_search_tail_latency() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.sqlite3");
    let (first, _) = store(&path);
    for n in 0..512 {
        first
            .write(
                "reader",
                memory(&format!("fixture archive architecture row {n}")),
            )
            .unwrap();
    }
    let (second, _) = store(&path);
    let binary = std::env::current_exe().unwrap();
    let mut children: Vec<Child> = (0..2)
        .map(|id| {
            Command::new(&binary)
                .args([
                    "--exact",
                    "maintenance_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("KNOWLEDGE_COMPETITION_ROOT", dir.path())
                .env("KNOWLEDGE_COMPETITION_ID", id.to_string())
                .spawn()
                .unwrap()
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(dir.path().join("ready-0").exists()
        && dir.path().join("ready-1").exists())
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    std::fs::write(dir.path().join("start"), []).unwrap();
    let mut samples = Vec::new();
    for n in 0..300 {
        let start = Instant::now();
        let connection = if n % 2 == 0 { &first } else { &second };
        let hits = connection
            .search("reader", query("architecture"), None, None)
            .unwrap();
        assert!(!hits.is_empty());
        assert!(
            hits.iter()
                .all(|hit| hit.entry.content.contains("architecture"))
        );
        samples.push(start.elapsed().as_micros());
    }
    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }
    samples.sort_unstable();
    let db = rusqlite::Connection::open(&path).unwrap();
    let pages: u64 = db
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .unwrap();
    let page_size: u64 = db
        .pragma_query_value(None, "page_size", |row| row.get(0))
        .unwrap();
    let cache: i64 = db
        .pragma_query_value(None, "cache_size", |row| row.get(0))
        .unwrap();
    let metrics = first.storage_metrics().unwrap();
    assert!(metrics.sqlite_cache_bytes > 0);
    #[cfg(target_os = "linux")]
    let rss = std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap()
        .to_owned();
    #[cfg(not(target_os = "linux"))]
    let rss = "RSS Unsupported on this platform".to_owned();
    eprintln!(
        "search samples={} p50={}us p95={}us p99={}us SQLite={}B cache_setting={} (negative=KiB) {}",
        samples.len(),
        samples[150],
        samples[285],
        samples[297],
        pages * page_size,
        cache,
        rss
    );
    eprintln!(
        "active SQLite cache={}B schema={}B statements={}B vectors={}B",
        metrics.sqlite_cache_bytes,
        metrics.sqlite_schema_bytes,
        metrics.sqlite_statement_bytes,
        metrics.vector_encoded_bytes
    );
    assert_eq!(first.list("reader").unwrap().len(), 512);
    // 小规模回归上限用于发现意外秒级阻塞，不当作生产P99保证。
    assert!(samples[297] < 3_000_000);
}
#[test]
#[ignore = "由父测试传入临时库并实际运行"]
fn maintenance_child() {
    let root = std::path::PathBuf::from(
        std::env::var_os("KNOWLEDGE_COMPETITION_ROOT").unwrap(),
    );
    let id = std::env::var("KNOWLEDGE_COMPETITION_ID").unwrap();
    let (db, _) = store(&root.join("project.sqlite3"));
    std::fs::write(root.join(format!("ready-{id}")), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("start").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    for n in 0..100 {
        let now = n * 100;
        match db.acquire_lease("verify", &format!("worker-{id}"), now, 100) {
            Ok(lease) => {
                let publication = Publication {
                    lease: lease.clone(),
                    sources: vec![],
                    actions: vec![],
                    usage: Usage {
                        input_tokens: 0,
                        output_tokens: 0,
                    },
                    reserved_tokens: 0,
                    reserved_money_micros: 0,
                };
                match db.publish("reader", JobKind::Verify, publication, now) {
                    Ok(()) | Err(Error::LeaseLost) => {}
                    Err(error) => panic!("{error:?}"),
                }
                let _ = db.release_lease(&lease);
            }
            Err(Error::LeaseLost) => {}
            Err(error) => panic!("{error:?}"),
        }
        assert!(
            !db.search("reader", query("architecture"), None, None)
                .unwrap()
                .is_empty()
        );
    }
}
