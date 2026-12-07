use composition_compat::{
    Contract, InterfaceId, Method, Presence, Requirement, Shape,
};
use magumu::configuration::{ComponentConfig, Config};
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

fn contract(name: &str) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "optional".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "get".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    }
}

fn manifest(
    name: &str,
    requires: Vec<Requirement<Contract>>,
) -> serde_json::Value {
    json!({
        "name": name, "backend": "native", "path": "unused.so",
        "target": {"kind": "assembly", "inputs": null, "definition": {
            "name": name,
            "factory": {"backend":"native", "version":1, "source":"", "backend_options":{}, "limits": composition_compat::language::Limits::tool()},
            "input": {"kind":"Null"}, "types":{}, "requires": requires,
            "provides":[contract(name)], "children":[],
        }},
    })
}

proptest! {
    #[test]
    fn declared_names_include_optional_and_required_wins(required in any::<bool>(), native in any::<bool>()) {
        let mut document = manifest("consumer", vec![Requirement::optional(contract("provider"))]);
        if required {
            document["target"]["definition"]["requires"].as_array_mut().unwrap()
                .push(serde_json::to_value(Requirement::required(contract("provider"))).unwrap());
        }
        if !native { document["backend"] = json!("lua"); }
        let config: ComponentConfig = serde_json::from_value(document).unwrap();
        config.validate().unwrap();
        prop_assert!(config.all_declared_dependencies().contains(&"optional.provider/v1".into()));
        prop_assert_eq!(config.required_load_dependencies().contains(&"optional.provider/v1".into()), required);
        let encoded = serde_json::to_value(&config).unwrap();
        prop_assert_eq!(&encoded["target"]["definition"]["requires"][0]["presence"], &json!("Optional"));
    }
}

#[test]
fn root_graph_cycles_only_follow_required_edges() {
    for presence in [Presence::Optional, Presence::Required] {
        let mut document = serde_json::to_value(Config::demo()).unwrap();
        document["components"] = json!([
            manifest(
                "one",
                vec![Requirement {
                    target: contract("two"),
                    presence
                }]
            ),
            manifest(
                "two",
                vec![Requirement {
                    target: contract("one"),
                    presence
                }]
            ),
        ]);
        assert_eq!(
            Config::parse(&document.to_string()).is_ok(),
            presence == Presence::Optional
        );
    }
}

#[test]
fn native_subtree_preserves_optional_access_and_required_loading() {
    let mut root = manifest("root", vec![]);
    let child = manifest(
        "child",
        vec![
            Requirement::optional(contract("optional_provider")),
            Requirement::required(contract("required_provider")),
        ],
    );
    root["target"]["definition"]["children"] = json!([{
        "definition": child["target"]["definition"], "inputs": null,
    }]);
    let config: ComponentConfig = serde_json::from_value(root).unwrap();
    config.validate().unwrap();
    assert_eq!(
        config.required_load_dependencies(),
        vec!["optional.required_provider/v1"]
    );
    assert_eq!(
        config.all_declared_dependencies(),
        vec![
            "optional.optional_provider/v1",
            "optional.required_provider/v1"
        ]
    );
}

#[test]
fn optional_fingerprint_conflicts_are_rejected_before_loading() {
    let original = contract("provider");
    let mut incompatible = original.clone();
    incompatible.methods.get_mut("get").unwrap().output = Shape::String;
    let config: ComponentConfig = serde_json::from_value(manifest(
        "consumer",
        vec![
            Requirement::optional(original),
            Requirement::required(incompatible),
        ],
    ))
    .unwrap();
    assert!(config.validate().is_err());
}

#[test]
fn optional_privileged_dependency_is_rejected_and_unknown_fields_are_strict() {
    let mut privileged = contract("provider");
    privileged.interface = InterfaceId {
        namespace: "ui".into(),
        name: "theme_control".into(),
        major: 1,
    };
    let config: ComponentConfig = serde_json::from_value(manifest(
        "consumer",
        vec![Requirement::optional(privileged)],
    ))
    .unwrap();
    assert!(config.validate().is_err());
    let mut document = manifest(
        "consumer",
        vec![Requirement::optional(contract("provider"))],
    );
    document["target"]["definition"]["requires"][0]["unknown"] = json!(true);
    assert!(serde_json::from_value::<ComponentConfig>(document).is_err());
}
