//! 离线导入、实际CLI、恶意输入及目录激活；网络仅回环。
use magumu::model_catalog::{Discovery, discover, import_pi, save};
use serde_json::json;
use std::{path::Path, process::Command};
fn write(path: &Path, value: serde_json::Value) {
    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_magumu"))
}
#[test]
fn explicit_data_import_is_idempotent_and_excludes_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("models.json");
    write(
        &input,
        json!({"providers": {"origin": {
            "apiKey": "!touch /tmp/never-execute-pi-command",
            "baseUrl": "https://secret.invalid",
            "headers": {"Authorization": "DO-NOT-IMPORT"},
            "models": [{
                "id": "org/model/v1",
                "name": "目录名称",
                "contextWindow": 32768,
                "maxTokens": 2048,
                "reasoning": true,
                "cost": {"input": 1.5, "output": 4.0},
                "samplingParams": {"temperature": 0.4}
            }]
        }}}),
    );
    let discovered = discover(Some(&input)).unwrap();
    let first = import_pi(&discovered).unwrap();
    let second = import_pi(&discovered).unwrap();
    assert_eq!(first.catalog.revision, second.catalog.revision);
    let output = directory.path().join("catalog.json");
    save(&first.catalog, &output).unwrap();
    let text = std::fs::read_to_string(&output).unwrap();
    for secret in ["DO-NOT-IMPORT", "secret.invalid", "!touch", "temperature"] {
        assert!(!text.contains(secret), "{text}");
    }
    let entry = &first.catalog.entries[0];
    assert_eq!(entry.model, "org/model/v1");
    assert_eq!(entry.metadata.tools, None);
    assert_eq!(entry.metadata.cache, None);
    assert_eq!(
        entry.metadata.price.as_ref().unwrap().input_usd_per_million,
        Some(1.5)
    );
    let output = cli()
        .args(["config", "models", "import-pi", "--source"])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("新增 0，更新 0"));
}
#[test]
fn cache_precedence_and_custom_partial_overrides_keep_unknowns() {
    let directory = tempfile::tempdir().unwrap();
    let builtin = directory.path().join("builtin.json");
    let cache = directory.path().join("models-store.json");
    let custom = directory.path().join("models.json");
    write(
        &builtin,
        json!([{
            "provider": "origin", "id": "model", "contextWindow": 32768,
            "maxTokens": 2048, "reasoning": false,
            "cost": {"input": 1.0, "output": 2.0}
        }]),
    );
    write(
        &cache,
        json!({"origin": {
            "lastModified": 1794000000000_i64,
            "models": [{
                "provider": "origin",
                "id": "model",
                "contextWindow": 65536,
                "maxTokens": 2048,
                "cost": {"input": 1.0, "output": 2.0}
            }]
        }}),
    );
    write(
        &custom,
        json!({"providers": {"origin": {
            "modelOverrides": {"model": {"reasoning": true, "cost": {"output": 3.0}}}
        }}}),
    );
    let discovery = Discovery {
        builtin: Some(builtin),
        cache: Some(cache),
        custom: Some(custom),
        generated_at: Some("2026-01-01T00:00:00.000Z".into()),
        version: "fixture".into(),
    };
    let report = import_pi(&discovery).unwrap();
    let metadata = &report.catalog.entries[0].metadata;
    assert_eq!(metadata.context_length, Some(65536));
    assert_eq!(metadata.max_output_tokens, Some(2048));
    assert_eq!(metadata.reasoning, Some(true));
    assert_eq!(metadata.tools, None);
    let sources = &report.catalog.entries[0].field_sources;
    assert!(sources["context_length"].ends_with("models-store.json"));
    assert!(sources["max_output_tokens"].ends_with("models-store.json"));
    assert!(
        sources["price.input_usd_per_million"].ends_with("models-store.json")
    );
    assert!(sources["price.output_usd_per_million"].ends_with("models.json"));
    assert_eq!(
        metadata.price.as_ref().unwrap().input_usd_per_million,
        Some(1.0)
    );
    assert_eq!(
        metadata.price.as_ref().unwrap().output_usd_per_million,
        Some(3.0)
    );
}
#[test]
fn malicious_js_duplicate_keys_and_bad_shapes_never_replace_output() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.js");
    let output = directory.path().join("output.json");
    std::fs::write(&output, "sentinel").unwrap();
    for payload in [
        "export const MODELS = (() => { throw 'executed' })();",
        "{\"providers\":{},\"providers\":{}}",
        "{\"providers\":{\"origin\":{\"models\":[{\"id\":\"x\",\"maxTokens\":-1}]}}}",
        "{\"providers\":{\"origin\":{\"models\":[{\"id\":\"x\",\"reasoning\":\"AUTH_SENTINEL\"}]}}}",
    ] {
        std::fs::write(&input, payload).unwrap();
        let result = cli()
            .args(["config", "models", "import-pi", "--source"])
            .arg(&input)
            .arg("--out")
            .arg(&output)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            !String::from_utf8_lossy(&result.stderr).contains("AUTH_SENTINEL")
        );
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "sentinel");
    }
}
#[test]
fn no_model_headless_is_structured_and_demo_flag_is_removed() {
    let directory = tempfile::tempdir().unwrap();
    let configuration = directory.path().join("config.json");
    write(
        &configuration,
        json!({"roles": [{"name": "builder", "system_prompt": "fixture", "tools": []}],
        "providers": []}),
    );
    let output = cli()
        .args(["--headless", "--memory", "--no-log", "--config"])
        .arg(&configuration)
        .arg("--workspace")
        .arg(directory.path())
        .env("HOME", directory.path())
        .env("XDG_CONFIG_HOME", directory.path().join("global"))
        .env("XDG_STATE_HOME", directory.path().join("state"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("NoAvailableModel"),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("\"attempts\": []"), "{text}");
    let output = cli().arg("--demo").output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("unknown option --demo")
    );
}
