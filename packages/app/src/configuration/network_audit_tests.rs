//! 正式Catalog/Reader与便利Config共用审计声明，避免仅parse通过而启动拒绝。
use super::*;
use magumu_run_controller::network_audit::{CaptureMode, Mode};

#[test]
fn audit_catalog_accepts_body_scope_and_rejects_invalid_nested_fields() {
    let mut value =
        serde_json::to_value(crate::configuration::Config::demo()).unwrap();
    value["network_audit"] = serde_json::json!({
        "mode": "required",
        "capture": {"enabled": true, "mode": "body", "purposes": ["chat"]}
    });
    let catalog = Catalog::builtin().unwrap().compile().unwrap();
    catalog.validate(&value).unwrap();
    let parsed =
        crate::configuration::Config::parse(&value.to_string()).unwrap();
    assert_eq!(parsed.network_audit.mode, Mode::Required);
    assert_eq!(parsed.network_audit.capture.mode, CaptureMode::Body);
    value["network_audit"]["capture"]["unknown"] = true.into();
    assert!(catalog.validate(&value).is_err());
}
#[tokio::test(flavor = "current_thread")]
async fn audit_reader_preserves_explicit_mode_and_scope_at_bootstrap() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let mut config = crate::configuration::Config::demo();
            config.network_audit.mode = Mode::Required;
            config.network_audit.capture.enabled = true;
            config.network_audit.capture.mode = CaptureMode::Body;
            config.network_audit.capture.purposes =
                vec![magumu_run_controller::network_audit::Purpose::OAuth];
            let document = serde_json::to_value(&config).unwrap();
            let reader = install(&app, &document).await.unwrap();
            let loaded = reader.bootstrap(config).await.unwrap();
            assert_eq!(loaded.network_audit.mode, Mode::Required);
            assert_eq!(loaded.network_audit.capture.mode, CaptureMode::Body);
            assert_eq!(
                loaded.network_audit.capture.purposes,
                vec![magumu_run_controller::network_audit::Purpose::OAuth]
            );
            drop(reader);
            app.shutdown().await.unwrap();
        })
        .await;
}
