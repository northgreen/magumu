use super::*;

fn start() -> Start {
    Start {
        purpose: Purpose::OAuth,
        route: "https".into(),
        correlation: Correlation::default(),
        sent_bytes: None,
    }
}

#[test]
fn unused_store_is_lazy_and_first_request_persists_before_admission() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("state/audit");
    let mut store = store::Store::open(Settings::default(), Some(root.clone()));
    assert!(!root.exists(), "尚无请求时不创建持久状态");
    assert!(store.page(0, 10).unwrap().records.is_empty());
    assert!(!root.exists());

    let id = store.begin(start()).unwrap();
    assert!(root.join(format!("{id}.json")).is_file());
    assert!(root.join("audit.lock").is_file());
    drop(store);

    let mut reopened = store::Store::open(Settings::default(), Some(root));
    let page = reopened.page(0, 10).unwrap();
    assert_eq!(page.records[0].id, id);
    assert_eq!(page.records[0].outcome, Some(Outcome::Interrupted));
}
#[test]
fn reopen_marks_interruption_and_tightens_existing_record_permissions() {
    let root = tempfile::tempdir().unwrap();
    let mut store =
        store::Store::open(Settings::default(), Some(root.path().into()));
    store.begin(start()).unwrap();
    drop(store);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.path().join("1.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }
    let mut store =
        store::Store::open(Settings::default(), Some(root.path().into()));
    let page = store.page(0, 100).unwrap();
    assert_eq!(page.records[0].outcome, Some(Outcome::Interrupted));
    assert!(page.records[0].gap);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(root.path().join("1.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
#[test]
fn reading_pages_expires_terminal_files_and_preserves_pending_requests() {
    let root = tempfile::tempdir().unwrap();
    let mut store = store::Store::open(
        Settings {
            retention_ms: 1,
            max_records: 2,
            ..Settings::default()
        },
        Some(root.path().into()),
    );
    let first = store.begin(start()).unwrap();
    store
        .finish(first, Outcome::Completed, Progress::default())
        .unwrap();
    let second = store.begin(start()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    let page = store.page(0, 100).unwrap();
    assert_eq!(page.evicted, 1);
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].id, second);
    assert!(!root.path().join("1.json").exists());
    assert!(root.path().join("2.json").exists());
}
#[test]
fn audit_config_rejects_unknown_fields_null_zero_and_oversized_limits() {
    let original = serde_json::to_value(crate::Config::demo()).unwrap();
    for invalid in [
        serde_json::json!({"unknown": true}),
        serde_json::Value::Null,
        serde_json::json!({"max_records": 0}),
        serde_json::json!({"max_records": 4097}),
        serde_json::json!({"retention_ms": 0}),
        serde_json::json!({"mode": "unknown"}),
    ] {
        let mut value = original.clone();
        value["network_audit"] = invalid;
        assert!(crate::Config::parse(&value.to_string()).is_err());
    }
    let mut value = original;
    value["network_audit"] = serde_json::json!({"mode": "required"});
    assert_eq!(
        crate::Config::parse(&value.to_string())
            .unwrap()
            .network_audit
            .mode,
        Mode::Required
    );
}
