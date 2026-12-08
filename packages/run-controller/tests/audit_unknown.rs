//! 审计持久JSON保持旧数字可读，SDK未知计数显式保存null。
use magumu_run_controller::network_audit::Progress;
use serde_json::json;

#[test]
fn unknown_counts_roundtrip_as_null_instead_of_zero() {
    let progress = Progress::default();
    let value = serde_json::to_value(&progress).unwrap();
    assert!(value["received_bytes"].is_null());
    assert!(value["chunks"].is_null());
    assert!(value["status"].is_null());
    let decoded: Progress = serde_json::from_value(value).unwrap();
    assert_eq!(decoded.received_bytes, None);
    assert_eq!(decoded.chunks, None);
}

#[test]
fn historical_numeric_json_retains_exact_measured_counts() {
    let value = json!({
        "send_invoked": true,
        "sent_bytes": 19,
        "status": 200,
        "received_bytes": 7,
        "chunks": 1,
        "phase": "response_body"
    });
    let progress: Progress = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(progress.received_bytes, Some(7));
    assert_eq!(progress.chunks, Some(1));
    assert_eq!(serde_json::to_value(progress).unwrap(), value);
}
