//! 凭据声明的Schema回归；环境就绪状态不改变纯配置合法性。
use super::*;

fn provider(name: &str, key: Option<&str>) -> Value {
    let mut value = serde_json::json!({
        "name": name,
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9/v1/chat/completions",
        "models": [{
            "model": "model",
            "context_length": 131072
        }]
    });
    if let Some(key) = key {
        value["api_key_env"] = Value::String(key.into());
    }
    value
}

#[test]
fn missing_credential_declaration_remains_valid_after_defaults_merge() {
    let layer = serde_json::json!({
        "default_model": "missing/model",
        "roles": [{
            "name": "fixture",
            "system_prompt": "probe",
            "tools": ["fs.read"]
        }],
        "providers": [
            provider("missing", Some("MAGUMU_ABSENT_BATCH_TWO_KEY")),
            provider("available", None)
        ]
    });
    let mut merged = ConfigSnapshot::demo().document;
    builtin_merge_policy().merge(&mut merged, layer);
    let definition = discovery::catalog(&merged).unwrap().compile().unwrap();
    definition.validate(&merged).unwrap();
    Config::parse(&discovery::startup_document(&merged).to_string()).unwrap();
}

#[test]
fn owned_clipboard_settings_are_preserved_in_startup_dto() {
    let mut merged = ConfigSnapshot::demo().document;
    builtin_merge_policy().merge(
        &mut merged,
        serde_json::json!({
            "clipboard": {"osc52": true},
            "roles": [{
                "name": "reviewer",
                "system_prompt": "local test",
                "tools": []
            }],
            "providers": [provider("local", None)]
        }),
    );
    let definition = discovery::catalog(&merged).unwrap().compile().unwrap();
    definition.validate(&merged).unwrap();
    let startup = discovery::startup_document(&merged);
    assert_eq!(startup["clipboard"]["osc52"], true);
    let config = Config::parse(&startup.to_string()).unwrap();
    assert!(config.clipboard.osc52);
}
