//! Pi 1.5.2真实覆盖语义：完整记录替换、局部override与个人化目录。
use next_agents::model_catalog::{Discovery, import_pi};
use serde_json::{Value, json};
use std::path::Path;
fn write(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).unwrap();
}
fn sources(directory: &Path) -> Discovery {
    Discovery {
        builtin: Some(directory.join("builtin.json")),
        cache: Some(directory.join("models-store.json")),
        custom: None,
        generated_at: Some("2026-01-01T00:00:00.000Z".into()),
        version: "1.5.2".into(),
    }
}
#[test]
fn newer_cache_replaces_whole_record_and_stale_cache_keeps_builtin() {
    let directory = tempfile::tempdir().unwrap();
    let discovery = sources(directory.path());
    write(
        discovery.builtin.as_ref().unwrap(),
        &json!([{
            "provider": "origin",
            "id": "org/model",
            "contextWindow": 32768,
            "maxTokens": 2048,
            "reasoning": true
        }]),
    );
    let cache = json!({"origin": {
        "lastModified": 1794000000000_i64,
        "models": [{
            "provider": "origin",
            "id": "org/model",
            "contextWindow": 65536
        }]
    }});
    write(discovery.cache.as_ref().unwrap(), &cache);
    let report = import_pi(&discovery).unwrap();
    let metadata = &report.catalog.entries[0].metadata;
    assert_eq!(metadata.context_length, Some(65536));
    assert_eq!(metadata.max_output_tokens, None);
    assert_eq!(metadata.reasoning, None);
    let mut stale = cache;
    stale["origin"]["lastModified"] = json!(1);
    write(discovery.cache.as_ref().unwrap(), &stale);
    let report = import_pi(&discovery).unwrap();
    let metadata = &report.catalog.entries[0].metadata;
    assert_eq!(metadata.context_length, Some(32768));
    assert_eq!(metadata.max_output_tokens, Some(2048));
}
#[test]
fn personalized_openrouter_cache_replaces_catalog_without_last_modified() {
    let directory = tempfile::tempdir().unwrap();
    let discovery = sources(directory.path());
    write(
        discovery.builtin.as_ref().unwrap(),
        &json!([
            {"provider": "openrouter", "id": "first", "contextWindow": 32768},
            {"provider": "openrouter", "id": "second", "contextWindow": 65536}
        ]),
    );
    write(
        discovery.cache.as_ref().unwrap(),
        &json!({"openrouter": {
            "models": [{
                "provider": "openrouter",
                "id": "second",
                "contextWindow": 98304
            }]
        }}),
    );
    let report = import_pi(&discovery).unwrap();
    assert_eq!(report.catalog.entries.len(), 1);
    assert_eq!(report.catalog.entries[0].model, "second");
    assert_eq!(
        report.catalog.entries[0].metadata.context_length,
        Some(98304)
    );
    write(
        discovery.cache.as_ref().unwrap(),
        &json!({"openrouter": {"models": []}}),
    );
    assert_eq!(import_pi(&discovery).unwrap().catalog.entries.len(), 2);
}
#[test]
fn custom_definitions_keep_missing_capabilities_unknown_and_overrides_are_partial() {
    let directory = tempfile::tempdir().unwrap();
    let mut discovery = sources(directory.path());
    discovery.custom = Some(directory.path().join("models.json"));
    write(
        discovery.builtin.as_ref().unwrap(),
        &json!([{
            "provider": "origin",
            "id": "model",
            "contextWindow": 32768,
            "maxTokens": 2048,
            "reasoning": true
        }]),
    );
    write(discovery.cache.as_ref().unwrap(), &json!({}));
    write(
        discovery.custom.as_ref().unwrap(),
        &json!({"providers": {"origin": {
            "models": [{"id": "model"}],
            "modelOverrides": {"model": {"reasoning": false}}
        }}}),
    );
    let report = import_pi(&discovery).unwrap();
    let metadata = &report.catalog.entries[0].metadata;
    assert_eq!(metadata.context_length, None);
    assert_eq!(metadata.max_output_tokens, None);
    assert_eq!(metadata.reasoning, Some(false));
    assert_eq!(metadata.price, None);
}
#[test]
fn foreign_provider_cache_and_unknown_price_units_are_never_adopted() {
    let directory = tempfile::tempdir().unwrap();
    let discovery = sources(directory.path());
    write(
        discovery.builtin.as_ref().unwrap(),
        &json!([{
            "provider": "origin",
            "id": "model",
            "contextWindow": 32768,
            "cost": {"input": 7.0, "currency": "CNY", "unit": "token"}
        }]),
    );
    write(
        discovery.cache.as_ref().unwrap(),
        &json!({"origin": {
            "lastModified": 1794000000000_i64,
            "models": [{"provider": "other", "id": "model", "contextWindow": 65536}]
        }}),
    );
    let report = import_pi(&discovery).unwrap();
    assert_eq!(
        report.catalog.entries[0].metadata.context_length,
        Some(32768)
    );
    assert_eq!(report.catalog.entries[0].metadata.price, None);
}
