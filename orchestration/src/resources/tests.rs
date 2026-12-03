//! 小文件、稀疏与硬链接测试均使用独立临时目录。
use super::*;
use std::num::NonZeroU64;

#[test]
fn strict_positive_units_and_cross_limits() {
    for value in ["0", "-1", "1.2", "null", "\"1GiB\""] {
        let input = format!("{{\"task_disk_bytes\":{value}}}");
        assert!(serde_json::from_str::<ResourceSettings>(&input).is_err());
    }
    assert!(
        serde_json::from_str::<ResourceSettings>("{\"unknown\":1}").is_err()
    );
    let config = ResourceSettings {
        task_disk_bytes: NonZeroU64::new(u64::MAX).unwrap(),
        ..Default::default()
    };
    assert!(config.validate().is_err());
}
#[test]
fn hardlinks_sparse_symlinks_and_overlapping_roots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("nested")).unwrap();
    let file = std::fs::File::create(root.join("small")).unwrap();
    file.set_len(1 << 20).unwrap();
    std::fs::hard_link(root.join("small"), root.join("nested/alias")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/", root.join("escape")).unwrap();
    let roots =
        sensor::canonical_roots(&[root.into(), root.join("nested")]).unwrap();
    assert_eq!(roots.len(), 1);
    let result = sensor::scan(&roots, &ResourceSettings::default());
    assert_eq!(result.logical_bytes, 1 << 20);
    assert!(!result.partial);
    #[cfg(unix)]
    assert!(result.allocated_bytes.unwrap() < result.logical_bytes);
}
#[test]
fn bounded_scan_reports_partial() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..20 {
        std::fs::write(temp.path().join(index.to_string()), b"small").unwrap();
    }
    let config = ResourceSettings {
        scan_max_entries: NonZeroU64::new(5).unwrap(),
        ..Default::default()
    };
    let result = sensor::scan(&[temp.path().into()], &config);
    assert!(result.partial);
    assert!(result.entries <= 5);
}
fn owner(run: u64, root: &std::path::Path) -> Owner {
    Owner {
        project: "test-project".into(),
        workspace: root.to_path_buf().into(),
        agent: run,
        task: run,
        run,
        lease: 1,
    }
}
#[tokio::test(flavor = "current_thread")]
async fn shared_capacity_idempotency_alert_hysteresis_and_shutdown() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = crate::Application::new();
            application.start().await.unwrap();
            let temp = tempfile::tempdir().unwrap();
            let config = ResourceSettings {
                task_disk_bytes: NonZeroU64::new(8192).unwrap(),
                request_disk_max_bytes: NonZeroU64::new(16384).unwrap(),
                global_disk_bytes: NonZeroU64::new(16384).unwrap(),
                filesystem_floor_bytes: NonZeroU64::new(1).unwrap(),
                scan_interval_ms: NonZeroU64::new(100).unwrap(),
                ..Default::default()
            };
            install(&application, config).await.unwrap();
            let scope = application
                .scope("test-resource", vec![INTERFACE.into()])
                .await
                .unwrap();
            let object = scope.require(INTERFACE).await.unwrap();
            let budget =
                ResourceBudgetClient::new(object, scope.context()).unwrap();
            let first =
                budget.open(owner(1, temp.path())).await.unwrap().unwrap();
            let first = ResourceScopeClient::new(first.object, scope.context())
                .unwrap();
            let second =
                budget.open(owner(2, temp.path())).await.unwrap().unwrap();
            let second =
                ResourceScopeClient::new(second.object, scope.context())
                    .unwrap();
            assert_eq!(
                first
                    .status()
                    .await
                    .unwrap()
                    .unwrap()
                    .global_reserved_disk_bytes,
                16384
            );
            let before = first.request(8192).await.unwrap().unwrap().revision;
            assert_eq!(
                first.request(8192).await.unwrap().unwrap().revision,
                before
            );
            assert_eq!(
                budget.approved_extend(1, 12288).await.unwrap().unwrap_err(),
                ResourceError::Overbooked
            );
            assert_eq!(
                first.request(12288).await.unwrap().unwrap_err(),
                ResourceError::RequestLimit
            );
            std::fs::write(temp.path().join("payload"), vec![0_u8; 16384])
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(110)).await;
            first.sample().await.unwrap();
            assert!(first.poll_alert().await.unwrap().unwrap().1);
            assert!(first.poll_alert().await.unwrap().is_none());
            assert!(first.take_reminder().await.unwrap().is_some());
            assert!(first.take_reminder().await.unwrap().is_none());
            std::fs::remove_file(temp.path().join("payload")).unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(110)).await;
            first.sample().await.unwrap();
            assert!(!first.poll_alert().await.unwrap().unwrap().1);
            second.release().await.unwrap().unwrap();
            budget.approved_extend(1, 12288).await.unwrap().unwrap();
            assert_eq!(
                first
                    .status()
                    .await
                    .unwrap()
                    .unwrap()
                    .global_reserved_disk_bytes,
                12288
            );
            first.release().await.unwrap().unwrap();
            assert_eq!(
                first
                    .status()
                    .await
                    .unwrap()
                    .unwrap()
                    .global_reserved_disk_bytes,
                0
            );
            assert_eq!(
                first.request(1).await.unwrap().unwrap_err(),
                ResourceError::Released
            );
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
#[test]
fn process_facts_keep_unknown_attribution_empty() {
    let facts = sensor::process();
    assert_eq!(facts.child_tree_cpu_ms, None);
    assert_eq!(facts.child_tree_rss_bytes, None);
    #[cfg(target_os = "linux")]
    {
        assert!(facts.host_rss_bytes.unwrap() > 0);
        assert!(facts.host_cpu_ms.is_some());
    }
}
