//! 目录解析、Schema/Reader共用边界与缺省/null的行为对照。
use magumu::configuration::Config;
use magumu_run_controller::{Error, model_catalog::*};
use serde_json::{Value, json};
fn catalog() -> ModelCatalog {
    ModelCatalog::new(
        vec![Entry {
            provider: "origin".into(),
            model: "org/model/v1".into(),
            name: Some("目录展示名".into()),
            source: "fixture".into(),
            field_sources: Default::default(),
            metadata: Metadata {
                context_length: Some(32768),
                max_output_tokens: Some(2048),
                reasoning: Some(true),
                input_modalities: Some(vec!["text".into(), "image".into()]),
                ..Default::default()
            },
        }],
        "fixture-1".into(),
    )
    .unwrap()
}
fn document(path: &std::path::Path) -> Value {
    json!({"roles": [{
        "name": "builder",
        "system_prompt": "fixture",
        "tools": []
    }],
    "default_model": "proxy/org/remote",
    "catalogs": [{"name": "pi", "path": path}],
    "providers": [{
        "name": "proxy",
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9/generation",
        "models": [{
            "model": "org/remote",
            "metadata_from": "origin/org/model/v1"
        }]
    }]})
}
#[test]
fn metadata_inherits_without_changing_connection_or_remote_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.json");
    std::fs::write(&path, serde_json::to_vec(&catalog()).unwrap()).unwrap();
    let config = Config::parse(&document(&path).to_string()).unwrap();
    let provider = &config.providers[0];
    let model = &provider.models[0];
    assert_eq!(provider.endpoint, "http://127.0.0.1:9/generation");
    assert_eq!(provider.adapter, "openai-chat-completions");
    assert_eq!(model.name, "org/remote");
    assert_eq!(model.model, "org/remote");
    assert_eq!(model.context_length, 32768);
    assert_eq!(model.output_limit(), Some(2048));
    let metadata = &config.model_metadata["proxy/org/remote"];
    assert_eq!(metadata.metadata.reasoning, Some(true));
    assert_eq!(metadata.metadata.tools, None);
    assert_eq!(metadata.sources["context_length"], "fixture");
    let reader: magumu_run_controller::declarations::AgentSettings =
        serde_json::from_value({
            let mut value = document(&path);
            value.as_object_mut().unwrap().remove("version");
            value
        })
        .unwrap();
    assert_eq!(reader.providers[0].models[0].context_length, 32768);
}
#[test]
fn null_explicitly_clears_nullable_capabilities_and_overrides_remain_local() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.json");
    std::fs::write(&path, serde_json::to_vec(&catalog()).unwrap()).unwrap();
    let mut value = document(&path);
    value["providers"][0]["models"][0]["max_output_tokens"] = Value::Null;
    value["providers"][0]["models"][0]["reasoning"] = Value::Null;
    value["providers"][0]["models"][0]["output_limit"] = Value::Null;
    value["providers"][0]["models"][0]["context_length"] = json!(16384);
    let config = Config::parse(&value.to_string()).unwrap();
    assert_eq!(config.providers[0].models[0].output_limit(), None);
    assert_eq!(config.providers[0].models[0].output_reserve(), 4096);
    assert_eq!(
        config.model_metadata["proxy/org/remote"].metadata.reasoning,
        None
    );
    assert_eq!(config.providers[0].models[0].context_length, 16384);
    assert_eq!(catalog().entries[0].metadata.context_length, Some(32768));
}
#[test]
fn errors_keep_precise_paths_and_same_provider_effective_names_are_unique() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.json");
    std::fs::write(&path, serde_json::to_vec(&catalog()).unwrap()).unwrap();
    for field in ["name", "context_length", "metadata_from"] {
        let mut value = document(&path);
        value["providers"][0]["models"][0][field] = Value::Null;
        let error = Config::parse(&value.to_string()).unwrap_err().to_string();
        assert!(error.contains("/providers/0/models/0"), "{error}");
        assert!(error.contains(field), "{error}");
    }
    let mut value = document(&path);
    value["providers"][0]["models"][0]["metadata_from"] =
        json!("origin/missing");
    assert!(
        Config::parse(&value.to_string())
            .unwrap_err()
            .to_string()
            .contains("metadata_from 未找到")
    );
    let mut value = document(&path);
    let duplicate = value["providers"][0]["models"][0].clone();
    value["providers"][0]["models"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    assert!(Config::parse(&value.to_string()).is_err());
}
#[test]
fn relative_catalog_paths_are_resolved_by_file_loader() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.json");
    std::fs::write(path, serde_json::to_vec(&catalog()).unwrap()).unwrap();
    let config = directory.path().join("config.json");
    std::fs::write(
        &config,
        document(std::path::Path::new("catalog.json")).to_string(),
    )
    .unwrap();
    assert_eq!(
        Config::load(&config).unwrap().providers[0].models[0].name,
        "org/remote"
    );
}
#[test]
fn identity_and_selector_keep_slashes_and_declaration_order() {
    assert_eq!(
        split_reference("proxy/org/model/v2").unwrap(),
        ("proxy", "org/model/v2")
    );
    let available = vec!["zeta/one".into(), "alpha/org/two".into()];
    let selected = magumu_run_controller::model_selection::select(
        Some("missing/model"),
        Some("alpha/org/two"),
        &available,
    )
    .unwrap();
    assert_eq!(selected.resolved, "alpha/org/two");
    assert_eq!(selected.reason, "default");
    assert_eq!(
        magumu_run_controller::model_selection::select(
            None,
            Some("missing/default"),
            &available
        )
        .unwrap()
        .resolved,
        "zeta/one"
    );
    assert_eq!(
        magumu_run_controller::model_selection::select(None, None, &[]),
        Err(Error::NoAvailableModel)
    );
}
