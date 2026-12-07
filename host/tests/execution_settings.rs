//! 执行预算配置的严格格式和边界。
use composition_host::ExecutionSettings;

#[test]
fn defaults_and_all_explicit_boundaries_are_checked() {
    let defaults: ExecutionSettings = serde_json::from_str("{}").unwrap();
    defaults.validate().unwrap();
    assert!((1..=4).contains(&defaults.workers));
    assert!((1..=4).contains(&defaults.cpu_concurrency));
    for (field, maximum) in [
        ("workers", 64),
        ("cpu_concurrency", 64),
        ("queue_capacity", 65536),
        ("max_waiters", 65536),
        ("max_payload_bytes", 64 * 1024 * 1024),
    ] {
        for invalid in [
            serde_json::json!(0),
            serde_json::json!(maximum + 1),
            serde_json::Value::Null,
            serde_json::json!("1"),
            serde_json::json!(-1),
            serde_json::json!(1.5),
        ] {
            let value = serde_json::json!({ field: invalid });
            assert!(
                serde_json::from_value::<ExecutionSettings>(value).is_err()
            );
        }
        for valid in [1, maximum] {
            let value = serde_json::json!({ field: valid });
            serde_json::from_value::<ExecutionSettings>(value)
                .unwrap()
                .validate()
                .unwrap();
        }
    }
    assert!(serde_json::from_str::<ExecutionSettings>("null").is_err());
    assert!(
        serde_json::from_str::<ExecutionSettings>(r#"{"unknown":1}"#).is_err()
    );
    let mut direct = defaults;
    direct.workers = 0;
    assert!(direct.validate().is_err());
}
