//! 生成式继承、集合身份、严格配置及最终目录行为验收。
use magumu_agent::{Config, Error, Role, capability::Directory};
use proptest::prelude::*;
use serde_json::{Value, json};

fn config(roles: Value) -> magumu_agent::Result<Config> {
    Config::parse(&json!({"roles": roles, "providers": []}).to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn inheritance_preserves_unmentioned_rule_identity_and_order(
        name in "[a-z]{1,12}", write in any::<bool>(),
    ) {
        let parent = format!("parent-{name}");
        let child = format!("child-{name}");
        let roles = json!([
            {"name": &child, "extends": &parent, "permissions": [
                {"id": "same", "tool": "fs.read", "effect": "deny"}
            ]},
            {"name": &parent, "write": write, "permissions": [
                {"id": "same", "tool": "fs.read", "effect": "allow"},
                {"id": "keep", "tool": "fs.list", "effect": "deny"}
            ]}
        ]);
        let resolved = config(roles.clone()).unwrap();
        let role = &resolved.roles[0];
        prop_assert_eq!(role.write, write);
        prop_assert_eq!(role.permissions[0].id.as_str(), "same");
        prop_assert_eq!(role.permissions[1].id.as_str(), "keep");
        prop_assert_eq!(&role.permissions[0].effect,
            &magumu_agent::permission::Effect::Deny);
        prop_assert!(role.tools.contains(&"ctx_expand".into()));
        let raw: Vec<magumu_agent::roles::RawRole> =
            serde_json::from_value(roles).unwrap();
        let sources = magumu_agent::roles::resolve(&raw).unwrap();
        prop_assert_eq!(&sources[0].lineage,
            &vec!["Object".to_owned(), parent, child]);
        let encoded = serde_json::to_value(&resolved).unwrap();
        let restored = Config::parse(&encoded.to_string()).unwrap();
        prop_assert_eq!(&resolved.roles, &restored.roles);
    }

    #[test]
    fn explicit_false_empty_and_replace_have_distinct_results(
        name in "[a-z]{1,12}",
    ) {
        let parent = format!("parent-{name}");
        let roles = json!([
            {"name": &parent, "write": true, "tools": ["fs.read"]},
            {"name": format!("inherit-{name}"), "extends": &parent},
            {"name": format!("clear-{name}"), "extends": &parent,
                "write": false, "tools": []},
            {"name": format!("replace-{name}"), "extends": &parent,
                "mode": "replace", "system_prompt": name}
        ]);
        let resolved = config(roles).unwrap();
        prop_assert!(resolved.roles[1].write);
        prop_assert!(resolved.roles[1].tools.contains(&"fs.read".into()));
        prop_assert!(!resolved.roles[2].write);
        prop_assert!(resolved.roles[2].tools.is_empty());
        prop_assert!(resolved.roles[3].tools.is_empty());
        prop_assert!(!resolved.roles[3].write);
    }

    #[test]
    fn strict_graph_and_field_errors_are_configuration_errors(
        name in "[a-z]{1,12}",
    ) {
        for roles in [
            json!([{"name": &name, "extends": "missing"}]),
            json!([{"name": &name, "extends": &name}]),
            json!([{"name": &name}, {"name": &name}]),
            json!([{"name": &name, "write": null}]),
            json!([{"name": &name, "tools": null}]),
            json!([{"name": &name, "mode": "invalid"}]),
            json!([{"name": &name, "surprise": true}]),
            json!([{"name": &name, "tools": ["fs.read", "fs.read"]}]),
            json!([{"name": &name, "disabled_tools": [" "]}]),
        ] {
            prop_assert!(matches!(config(roles), Err(Error::Configuration(_))));
        }
    }

    #[test]
    fn disabled_groups_filter_direct_nested_and_live_members(
        name in "user[.][a-z]{1,12}",
    ) {
        let document = json!({
            "providers": [],
            "roles": [{"name": "reader", "tools": ["fs.read"],
                "capabilities": ["builtin.read"],
                "disabled_capabilities": [&name]}],
            "capabilities": [{"name": &name, "description": name,
                "members": [{"kind": "capability", "name": "builtin.read"}]}]
        });
        let settings = Config::parse(&document.to_string()).unwrap();
        let directory = Directory::new(&settings.capabilities).unwrap();
        let selected = directory.resolve(&settings.roles[0]).unwrap();
        prop_assert!(!selected.contains("fs.read"));
        prop_assert!(!selected.contains("fs.list"));
        prop_assert!(selected.contains("ctx_expand"));
        prop_assert!(!settings.roles[0].allows(&selected, "fs.read",
            &magumu_agent::Permission::Read));
    }

    #[test]
    fn old_resolved_role_recovers_with_empty_exclusions(
        name in "[a-z]{1,12}",
    ) {
        let role: Role = serde_json::from_value(json!({
            "name": name, "system_prompt": "legacy", "tools": ["fs.read"]
        })).unwrap();
        prop_assert!(role.disabled_tools.is_empty());
        prop_assert!(role.disabled_capabilities.is_empty());
        prop_assert_eq!(&role.tools, &vec!["fs.read".to_owned()]);
    }
}
