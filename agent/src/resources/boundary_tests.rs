//! 扫描推进、传感器注入、租约隔离及中断恢复。
use super::ledger::{Claim, Ledger, RootSample};
use super::*;
use std::num::NonZeroU64;

#[test]
fn request_targets_are_positive_atomic_and_cannot_expand_configured_limits() {
    let mut state = injected(Some(20 << 30));
    let allocation = Allocation {
        disk_bytes: 4096,
        cpu_seconds: Some(30),
        cpu_cores: Some(1),
        concurrency: Some(2),
        memory_bytes: Some(2 << 30),
    };
    let status =
        request::apply(&mut state, 3, allocation.clone(), false).unwrap();
    assert_eq!(status.cpu_seconds, 30);
    assert_eq!(status.cpu_cores, 1);
    assert_eq!(status.concurrency, 2);
    assert_eq!(status.host_memory_target_bytes, 2 << 30);
    for cpu in [0, 601] {
        let invalid = Allocation {
            cpu_seconds: Some(cpu),
            ..allocation.clone()
        };
        assert_eq!(
            request::apply(&mut state, 3, invalid, true).unwrap_err(),
            ResourceError::RequestLimit
        );
        assert_eq!(state.status(3).unwrap().cpu_seconds, 30);
    }
}

#[test]
fn cursor_finishes_a_tree_larger_than_one_batch() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..30 {
        std::fs::write(temp.path().join(index.to_string()), b"payload")
            .unwrap();
    }
    let config = ResourceSettings {
        scan_max_entries: NonZeroU64::new(4).unwrap(),
        ..Default::default()
    };
    let mut cursor = Some(scan::Cursor::new(temp.path().into()));
    let mut complete = None;
    for _ in 0..20 {
        let (next, fact) = cursor.take().unwrap().step(&config);
        cursor = next;
        if cursor.is_none() {
            complete = Some(fact);
            break;
        }
        assert!(fact.partial);
    }
    let complete = complete.expect("游标须继续上批位置直至完成");
    assert!(!complete.partial);
    assert_eq!(complete.logical_bytes, 30 * 7);
}
fn injected(available: Option<u64>) -> Ledger {
    let root = std::path::PathBuf::from("/sensor-test");
    let owner = Owner {
        project: "sensor".into(),
        workspace: root.clone().into(),
        agent: 1,
        task: 2,
        run: 3,
        lease: 7,
    };
    let mut ledger = Ledger::new(ResourceSettings::default());
    ledger.claims.insert(
        3,
        Claim {
            cpu_seconds: 600,
            cpu_cores: 2,
            concurrency: 4,
            memory_bytes: 4 << 30,
            completed_cpu_ms: None,
            cpu_complete: true,
            owner,
            root: root.clone(),
            reserved: 4096,
            approved: 4096,
            children: vec![],
            process: Default::default(),
            released: false,
            alerted: false,
            last_alert_ms: None,
            revision: 1,
            delivered_revision: 1,
        },
    );
    ledger.samples.insert(
        root,
        RootSample {
            baseline: Some(8192),
            disk: sensor::DiskObservation {
                allocated_bytes: Some(8192),
                filesystem_available_bytes: vec![available],
                sampled_at_ms: now_ms(),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    ledger
}
#[test]
fn injected_low_space_blocks_admission_and_alerts_once() {
    let mut ledger = injected(Some(100));
    assert_eq!(ledger.admit(3), Err(ResourceError::DiskLow));
    assert_eq!(ledger.alerts(3).len(), 1);
    assert!(ledger.alerts(3).is_empty());
    let sample = ledger.samples.values_mut().next().unwrap();
    sample.disk.filesystem_available_bytes = vec![Some(20 << 30)];
    assert_eq!(ledger.admit(3), Ok(()));
    assert_eq!(ledger.alerts(3), vec![(3, 3, false)]);
}
#[test]
fn unknown_is_preserved_and_release_retains_physical_responsibility() {
    let mut ledger = injected(None);
    let before = ledger.status(3).unwrap();
    assert_eq!(before.disk.filesystem_available_bytes, vec![None]);
    assert_eq!(before.process.child_tree_rss_bytes, None);
    ledger.release(3).unwrap();
    let sample = ledger.samples.values_mut().next().unwrap();
    sample.disk.allocated_bytes = Some(32768);
    assert_eq!(ledger.total(), 0);
    assert_eq!(ledger.status(3).unwrap().disk.allocated_bytes, Some(32768));
    assert_eq!(ledger.alerts(3).len(), 1);
    assert_eq!(
        ledger.request(3, 4096).unwrap_err(),
        ResourceError::Released
    );
}
#[test]
fn resource_schema_examples_and_default_match_strict_runtime() {
    let definition =
        composition_config::Definition::typed::<ResourceSettings>("resources")
            .unwrap()
            .compile()
            .unwrap();
    let config: ResourceSettings =
        definition.decode(serde_json::json!({})).unwrap();
    assert_eq!(config.filesystem_floor_bytes.get(), 10 << 30);
    for field in ["task_disk_bytes", "task_cpu_seconds", "host_memory_bytes"] {
        for value in [
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("1"),
            serde_json::Value::Null,
        ] {
            let input = serde_json::json!({field: value});
            assert!(definition.validate(&input).is_err());
            assert!(serde_json::from_value::<ResourceSettings>(input).is_err());
        }
    }
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn actual_child_rss_and_cpu_are_distinct_from_host() {
    let mut child = tokio::process::Command::new("sleep")
        .arg("2")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let root = process::root(child.id().unwrap()).unwrap();
    let observation =
        tokio::task::spawn_blocking(move || process::sample(&[root]))
            .await
            .unwrap();
    assert!(observation.host_rss_bytes.unwrap() > 0);
    assert!(observation.child_tree_rss_bytes.unwrap() > 0);
    assert!(observation.child_tree_cpu_ms.is_some());
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
#[test]
fn schema_examples_are_checked_as_annotations_not_constraints() {
    let schema = serde_json::json!({"type": "integer", "minimum": 1,
        "examples": [3]});
    crate::schema::check_schema(&schema).unwrap();
    crate::schema::validate(&schema, &serde_json::json!(7)).unwrap();
    assert!(
        crate::schema::check_schema(&serde_json::json!({
            "type": "integer", "minimum": 1, "examples": [0]
        }))
        .is_err()
    );
}
