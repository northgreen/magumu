//! 身份和报价静态约束与真实配置Reader保持一致，包括JSONLS尾换行语义。
use composition_config::Definition;
use next_agent::{Config, ModelConfig, ProviderConfig};
use serde_json::{Value, json};
fn document() -> Value {
    json!({
        "version": 2,
        "roles": [{
            "name": "fixture",
            "system_prompt": "fixture",
            "tools": []
        }],
        "providers": [{
            "name": "proxy",
            "adapter": "openai-chat-completions",
            "endpoint": "http://127.0.0.1:9/generate",
            "models": [{
                "name": "main",
                "model": "org/remote",
                "context_length": 32768
            }]
        }]
    })
}
#[test]
fn schema_and_reader_reject_control_and_boundary_whitespace_identities() {
    let schema = Definition::typed::<Config>("application")
        .unwrap()
        .compile()
        .unwrap();
    for name in [
        "",
        " id",
        "id ",
        "id\n",
        "\0id",
        "id\0",
        "id\u{85}",
        "id\u{2028}",
        "\u{feff}id",
    ] {
        let mut value = document();
        value["providers"][0]["models"][0]["name"] = json!(name);
        assert!(schema.validate(&value).is_err(), "schema name {name:?}");
        assert!(
            Config::parse(&value.to_string()).is_err(),
            "reader name {name:?}"
        );
        value["providers"][0]["models"][0]["name"] = json!("main");
        value["default_model"] = json!(format!("proxy/{name}"));
        assert!(
            schema.validate(&value).is_err(),
            "schema reference {name:?}"
        );
        assert!(
            Config::parse(&value.to_string()).is_err(),
            "reader reference {name:?}"
        );
    }
    for name in ["org/model/v1", "模型-😀", "foo bar"] {
        let mut value = document();
        value["providers"][0]["models"][0]["name"] = json!(name);
        schema.validate(&value).unwrap();
        Config::parse(&value.to_string()).unwrap();
    }
}
#[test]
fn raw_provider_omission_materializes_but_resolved_models_require_their_name() {
    let mut value = document();
    value["providers"][0]["models"][0]
        .as_object_mut()
        .unwrap()
        .remove("name");
    let provider: ProviderConfig = serde_json::from_value(value["providers"][0].clone()).unwrap();
    assert_eq!(provider.models[0].name, "org/remote");
    assert!(
        serde_json::from_value::<ModelConfig>(value["providers"][0]["models"][0].clone()).is_err()
    );
    let config = Config::parse(&value.to_string()).unwrap();
    assert_eq!(config.providers[0].models[0].name, "org/remote");
}
#[test]
fn negative_prices_and_provider_path_separators_are_rejected() {
    let schema = Definition::typed::<Config>("application")
        .unwrap()
        .compile()
        .unwrap();
    let mut value = document();
    value["providers"][0]["models"][0]["price"] = json!({
        "input_usd_per_million": -1
    });
    assert!(schema.validate(&value).is_err());
    assert!(Config::parse(&value.to_string()).is_err());
    let mut value = document();
    value["providers"][0]["name"] = json!("invalid/provider");
    assert!(schema.validate(&value).is_err());
    assert!(Config::parse(&value.to_string()).is_err());
}
