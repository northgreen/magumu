//! Managed file location and fixed-size paging with synthetic temporary files.
#![cfg(feature = "runtime")]
#[path = "performance_baseline/files.rs"]
mod files;
#[path = "../../test-support/performance.rs"]
#[allow(dead_code)]
mod performance;
#[allow(dead_code)]
mod support;

#[tokio::test(flavor = "current_thread")]
#[ignore = "business-samples-v2 producer; run alone with --test-threads=1"]
async fn performance_algorithms() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut report =
                performance::Report::new("file-algorithms-20261212-v2");
            let env = support::Environment::new().await;
            let root = env.root.path().to_path_buf();
            let attachments = tempfile::tempdir().unwrap();
            let registrations = env
                .directory
                .builtins(magumu_tools_provider::runtime::AttachmentStore::new(
                    attachments.path().into(),
                ))
                .unwrap();
            for bytes in [1024 * 1024, 16 * 1024 * 1024] {
                files::collect(&mut report, &env, bytes).await;
            }
            assert!(env.children.borrow().is_empty());
            assert!(env.finished.borrow().is_empty());
            drop(registrations);
            env.close().await;
            assert!(!root.exists(), "workspace temporary root reclaimed");
            attachments.close().unwrap();
            report.finish(serde_json::json!({
            "file_bytes": [1048576, 16777216], "line_bytes": 64,
            "page_lines": 100, "positions": ["first", "total_lines - 199"],
            "cold": "fresh canonical path; line-index miss; OS cache warm",
            "warm": "same path/version; deep index hit; first line direct seek",
            "cursor": "next page; same path and version",
            "timed_path": "managed fs.read including authorization and schema",
            "fixture_seed": 20261212, "max_live_fixture_bytes": 16777216,
            "resource": "returned page UTF-8 bytes",
        }));
        })
        .await;
}
