use next_agent::*;
use serde_json::{Value, json};
fn manifest() -> Value {
    json!({"name":"model","backend":"lua","path":"module.lua","target":{"kind":"model","alias":"demo"},"requires":[]})
}
fn parse(value: Value) -> Result<ComponentConfig> {
    ComponentConfig::parse(&value.to_string(), std::path::Path::new("/config"))
}
#[test]
fn strict_component_fields_and_capabilities_are_validated_before_loading() {
    let parsed = parse(manifest()).unwrap();
    assert_eq!(parsed.path, std::path::Path::new("/config/module.lua"));
    assert_eq!(parsed.interface(), "agent.model_64656d6f/v1");
    for value in [
        json!({"unknown":true}),
        json!({"backend":"python"}),
        json!({"path":""}),
        json!({"name":"../invalid"}),
        json!({"requires":["agent.coordinator/v1"]}),
        json!({"requires":["ui.desktop/v1"]}),
        json!({"requires":["test.x/v01"]}),
        json!({"requires":["test.x/v1","test.x/v1"]}),
        json!({"requires":["agent.model_64656d6f/v1"]}),
        json!({"entry":"generate"}),
        json!({"target":{"kind":"model","alias":"","oops":true}}),
    ] {
        let mut input = manifest();
        for (key, value) in value.as_object().unwrap() {
            input[key] = value.clone();
        }
        assert!(parse(input.clone()).is_err(), "{input}");
    }
    for interface in [
        "ui.desktop/v1",
        "ui.desktop_control/v1",
        "agent.policy/v1",
        "app.components/v1",
    ] {
        let mut input = manifest();
        input["target"] = json!({"kind":"service","interface":interface,"ui":true});
        assert!(parse(input).is_err(), "{interface}");
    }
    let mut input = manifest();
    input["target"] = json!({"kind":"service","interface":"late.panel/v1","ui":true});
    input["requires"] = json!(["agent.model_64656d6f/v1"]);
    assert!(parse(input).is_err());
}
#[test]
fn component_lists_reject_duplicates_cycles_and_mismatched_contracts() {
    let mut config = Config::demo();
    let one = parse(manifest()).unwrap();
    config.components = vec![one.clone(), one];
    assert!(config.validate().is_err());
    let mut a = manifest();
    a["name"] = json!("a");
    a["target"] = json!({"kind":"service","interface":"late.a/v1"});
    a["requires"] = json!(["late.b/v1"]);
    let mut b = a.clone();
    b["name"] = json!("b");
    b["target"] = json!({"kind":"service","interface":"late.b/v1"});
    b["requires"] = json!(["late.a/v1"]);
    config.components = vec![parse(a).unwrap(), parse(b).unwrap()];
    assert!(config.validate().is_err());
    let mut input = manifest();
    input["target"] = json!({"kind":"service","interface":"late.a/v1","contract":{"interface":{"namespace":"late","name":"b","major":1},"types":{},"methods":{"ready":{"arguments":[],"output":{"kind":"Null"}}}}});
    assert!(parse(input).is_err());
}
#[test]
fn config_resolves_component_paths_relative_to_its_file_without_changing_version_one() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = serde_json::to_value(Config::demo()).unwrap();
    config["components"] = json!([manifest()]);
    let path = directory.path().join("config.json");
    std::fs::write(&path, config.to_string()).unwrap();
    let loaded = Config::load(&path).unwrap();
    assert_eq!(loaded.version, 1);
    assert_eq!(
        loaded.components[0].path,
        directory.path().join("module.lua")
    );
}
