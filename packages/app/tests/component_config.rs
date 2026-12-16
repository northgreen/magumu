use magumu::configuration::{ComponentConfig, ComponentTarget, Config};
use magumu_run_controller::*;

#[test]
fn assembly_validates_exports_across_empty_ownership_ancestors() {
    use composition_compat::assembly::{
        AssemblyDefinition, AssemblyFactory, AssemblyInstance,
    };
    use composition_compat::{
        Contract, Data, InterfaceId, Method, Shape, Value as Wire, language,
    };
    use std::collections::BTreeMap;
    let mut root = AssemblyDefinition {
        name: "root".into(),
        factory: AssemblyFactory {
            backend: "lua".into(),
            version: 2,
            source: "return function() end".into(),
            backend_options: Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        },
        input: Shape::Null,
        types: BTreeMap::new(),
        requires: vec![],
        provides: vec![],
        children: vec![],
    };
    let mut leaf = root.clone();
    leaf.name = "leaf".into();
    leaf.provides.push(Contract {
        interface: InterfaceId {
            namespace: "late".into(),
            name: "child".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "ready".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    });
    root.children.push(AssemblyInstance {
        definition: Box::new(leaf),
        inputs: Wire::Null,
    });
    let mut config = parse(manifest()).unwrap();
    config.target = ComponentTarget::Assembly {
        definition: Box::new(root.clone()),
        inputs: Wire::Null,
        ui: false,
    };
    config.validate().unwrap();
    assert_eq!(config.interfaces(), vec!["late.child/v1"]);
    assert_eq!(config.interface(), "late.child/v1");

    // 同一严格JSON入口支持无导出根；整图无导出及外层伪造依赖仍拒绝
    let json = serde_json::to_value(&config).unwrap();
    parse(json).unwrap();
    config.requires.push("late.extra/v1".into());
    assert!(config.validate().is_err());
    config.requires.clear();
    root.children.clear();
    config.target = ComponentTarget::Assembly {
        definition: Box::new(root),
        inputs: Wire::Null,
        ui: false,
    };
    assert!(config.validate().is_err());
}
#[test]
fn language_dependencies_participate_in_startup_cycle_checks_without_becoming_business_dependencies()
 {
    let mut config = serde_json::to_value(Config::demo()).unwrap();
    config["components"] = json!([
        {
            "name": "lua-runtime",
            "backend": "js",
            "path": "lua.js",
            "target": {"kind": "backend", "language": "lua"}
        },
        {
            "name": "js-runtime",
            "backend": "lua",
            "path": "js.lua",
            "target": {"kind": "backend", "language": "js"}
        }
    ]);
    assert!(Config::parse(&config.to_string()).is_err());
    let mut input = manifest();
    input["requires"] =
        json!([composition_compat::language::identity("lua", 1).key()]);
    assert!(
        parse(input).is_err(),
        "普通模块不能获得语言工厂的宿主管理能力"
    );
}
#[test]
fn adapter_factories_cannot_be_replaced_as_generic_services_or_granted_to_arbitrary_modules()
 {
    let interface =
        components::adapter::interface("openai-chat-completions", 1);
    let mut input = manifest();
    input["target"] = json!({"kind":"service","interface":interface});
    assert!(parse(input.clone()).is_err());
    input["target"] = json!({"kind":"model","alias":"demo"});
    input["requires"] = json!([interface]);
    assert!(parse(input.clone()).is_err());
    input["target"] = json!({"kind":"adapter","api_type":"custom-api"});
    input["requires"] = json!([]);
    assert!(parse(input).is_ok());
}
use serde_json::{Value, json};
#[test]
fn context_inspection_is_a_private_capability_not_an_ordinary_extension_grant()
{
    let mut input = manifest();
    input["requires"] = json!([components::inspection::INTERFACE]);
    assert!(parse(input).is_err());
    let mut input = manifest();
    input["target"] = json!({
        "kind":"service",
        "interface":components::inspection::INTERFACE,
    });
    assert!(parse(input).is_err());
}

#[test]
fn network_audit_requires_explicit_privileged_profile() {
    for publication in [false, true] {
        let mut input = manifest();
        if publication {
            input["target"] = json!({
                "kind": "service",
                "interface": magumu_run_controller::network_audit::INTERFACE
            });
        } else {
            input["requires"] =
                json!([magumu_run_controller::network_audit::INTERFACE]);
        }
        let config = ComponentConfig::parse(
            &input.to_string(),
            std::path::Path::new("/config"),
        )
        .unwrap();
        assert!(config.validate().is_err(), "普通扩展不能读取或伪造全局审计");
        assert!(config.validate_for_profile(true).is_ok());
    }
}
fn manifest() -> Value {
    json!({
        "name": "model",
        "backend": "lua",
        "path": "module.lua",
        "target": {"kind": "model", "alias": "demo"},
        "requires": []
    })
}
fn parse(value: Value) -> Result<ComponentConfig> {
    let config = ComponentConfig::parse(
        &value.to_string(),
        std::path::Path::new("/config"),
    )?;
    // 清单语法与宿主授权分开校验；本组断言覆盖未批准的普通profile。
    config.validate()?;
    Ok(config)
}
#[test]
fn privileged_manifests_require_explicit_host_profile_after_parsing() {
    let mut input = manifest();
    input["target"] = json!({
        "kind": "service",
        "interface": "agent.policy/v1"
    });
    input["requires"] = json!(["agent.coordinator/v7"]);
    let config = ComponentConfig::parse(
        &input.to_string(),
        std::path::Path::new("/config"),
    )
    .unwrap();
    assert!(config.validate().is_err());
    assert!(config.validate_for_profile(true).is_ok());
}
#[test]
fn strict_component_fields_and_capabilities_are_validated_before_loading() {
    let parsed = parse(manifest()).unwrap();
    assert_eq!(parsed.path, std::path::Path::new("/config/module.lua"));
    assert_eq!(parsed.interface(), "agent.model_64656d6f/v6");
    let mut custom = manifest();
    custom["backend"] = json!("python");
    assert!(
        parse(custom).is_ok(),
        "语言名称必须开放，存在性在装配时解析"
    );
    for value in [
        json!({"unknown":true}),
        json!({"backend":"bad/backend"}),
        json!({"backend_version":0}),
        json!({"limits":{"instructions":0}}),
        json!({"path":""}),
        json!({"name":"../invalid"}),
        json!({"requires":["agent.coordinator/v7"]}),
        json!({"requires":["app.journal_session_load/v3"]}),
        json!({"requires":["ui.desktop/v1"]}),
        json!({"requires":["test.x/v01"]}),
        json!({"requires":["test.x/v1","test.x/v1"]}),
        json!({"requires":["agent.model_64656d6f/v6"]}),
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
        "ui.tool_presenters/v1",
        "ui.tool_binding_66732e6c697374_1/v1",
        "agent.policy/v1",
        "app.components/v1",
    ] {
        let mut input = manifest();
        input["target"] =
            json!({"kind":"service","interface":interface,"ui":true});
        assert!(parse(input).is_err(), "{interface}");
    }
    let mut input = manifest();
    input["target"] =
        json!({"kind":"service","interface":"late.panel/v1","ui":true});
    input["requires"] = json!(["agent.model_64656d6f/v1"]);
    assert!(parse(input).is_err());
    let mut input = manifest();
    input["target"] =
        json!({"kind":"service","interface":"late.display/v1","ui":true});
    input["requires"] = json!([
        "ui.tool_presenters/v1",
        "ui.tool_binding_66732e6c697374_1/v1"
    ]);
    assert!(
        parse(input.clone()).is_ok(),
        "展示器只需被明确授予UI只读绑定"
    );
    input["requires"] = json!(["agent.tool_66732e6c697374_1/v1"]);
    assert!(parse(input).is_err(), "界面展示不能获得真实工具执行入口");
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
    input["target"] = json!({
        "kind": "service",
        "interface": "late.a/v1",
        "contract": {
            "interface": {"namespace": "late", "name": "b", "major": 1},
            "types": {},
            "methods": {
                "ready": {"arguments": [], "output": {"kind": "Null"}}
            }
        }
    });
    assert!(parse(input).is_err());
}
#[test]
fn config_resolves_component_paths_relative_to_its_source() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = serde_json::to_value(Config::demo()).unwrap();
    config["components"] = json!([manifest()]);
    let path = directory.path().join("config.json");
    std::fs::write(&path, config.to_string()).unwrap();
    let loaded = Config::load(&path).unwrap();
    assert_eq!(
        loaded.components[0].path,
        directory.path().join("module.lua")
    );
}
