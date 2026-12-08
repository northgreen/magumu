//! 默认feature的纯合同属性：wire往返、Schema字段及严格LSP配置。
use composition_compat::ComponentValue;
use magumu_tools_provider::permission::{Effect, Rule};
use magumu_tools_provider::{Permission, ToolSpec};
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn tool_wire_and_json_keep_every_field(name in "[a-z]{1,20}",
        generation in any::<u64>(), parallel in any::<bool>(),
        minimum in 0u32..1000)
    {
        let spec = ToolSpec {
            default_policy: Some(vec![Rule {
                id: format!("{name}.allow"), tool: name.clone(),
                effect: Effect::Allow, condition: None,
            }]),
            name, description: "中文说明".into(),
            input: json!({"type": "integer", "minimum": minimum}),
            output: json!({"type": "object"}), generation,
            permission: Permission::Read, parallel,
        };
        let value = spec.clone().into_value().unwrap();
        prop_assert_eq!(ToolSpec::from_value(value).unwrap(), spec.clone());
        let json = serde_json::to_value(&spec).unwrap();
        let parsed = serde_json::from_value::<ToolSpec>(json).unwrap();
        prop_assert_eq!(parsed, spec);
    }
    #[test]
    fn lsp_unknown_fields_and_null_are_rejected(name in "[a-z]{1,20}") {
        let config = json!({"servers": [{
            "name": name, "workspace": std::env::temp_dir(),
            "language": "rust", "program": "rust-analyzer"
        }]});
        let parsed: magumu_tools_provider::lsp::Settings =
            serde_json::from_value(config.clone()).unwrap();
        prop_assert!(parsed.validate().is_ok());
        let mut unknown = config;
        unknown["servers"][0]["unknown"] = json!(true);
        prop_assert!(serde_json::from_value::<
            magumu_tools_provider::lsp::Settings>(unknown).is_err());
        let null_servers = json!({"servers": null});
        prop_assert!(serde_json::from_value::<
            magumu_tools_provider::lsp::Settings>(null_servers).is_err());
    }
}
