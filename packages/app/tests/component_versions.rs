//! 用户清单省略major时，明确服务引用与实际发布声明使用同一解析规则。
use magumu::configuration::{Config, resolve_component_versions};
use serde_json::json;

#[test]
fn default_adapter_target_major_matches_factory_contract() {
    use magumu::configuration::ComponentTarget;
    use magumu_run_controller::components::adapter::{
        ADAPTER_PROTOCOL_MAJOR, OPENAI,
    };
    let target: ComponentTarget = serde_json::from_value(json!({
        "kind": "adapter", "api_type": OPENAI,
    }))
    .unwrap();
    assert!(matches!(
        target,
        ComponentTarget::Adapter {
            version: ADAPTER_PROTOCOL_MAJOR,
            ..
        }
    ));
}

#[test]
fn unique_backend_publication_resolves_actual_config_consumer() {
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["components"] = json!([
        {"name":"runtime", "backend":"native", "path":"language.so",
         "target":{"kind":"backend", "language":"lua", "version":2}},
        {"name":"model", "backend":"lua", "path":"model.lua",
         "target":{"kind":"model", "alias":"local"}}
    ]);
    let config = Config::parse(&document.to_string()).unwrap();
    assert_eq!(config.components[1].backend_version, 2);
    assert!(
        config.components[1]
            .required_load_dependencies()
            .iter()
            .any(|name| name.ends_with("/v2"))
    );
}

#[test]
fn ambiguous_publication_requires_selection_and_explicit_reference_is_unique() {
    let mut document = json!({"components":[
        {
            "name":"one",
            "target":{"kind":"backend", "language":"lua", "version":1}
        },
        {
            "name":"two",
            "target":{"kind":"backend", "language":"lua", "version":2}
        },
        {"name":"user", "backend":"lua"}
    ]});
    assert!(
        resolve_component_versions(&mut document)
            .unwrap_err()
            .to_string()
            .contains("多个major")
    );
    document["components"][2]["requires"] =
        json!([composition_compat::language::identity("lua", 2).key()]);
    resolve_component_versions(&mut document).unwrap();
    assert_eq!(document["components"][2]["backend_version"], 2);
    document["components"][2]["backend_version"] = json!(1);
    resolve_component_versions(&mut document).unwrap();
    assert_eq!(document["components"][2]["backend_version"], 1);
}
