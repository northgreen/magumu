//! 生成式继承、集合身份、严格配置及最终目录行为验收。
use magumu_run_controller::{
    AgentSettings, Error, Role, capability::Directory,
};
use proptest::prelude::*;
use serde_json::{Value, json};

fn config(roles: Value) -> magumu_run_controller::Result<AgentSettings> {
    AgentSettings::parse(&json!({"roles": roles, "providers": []}).to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn saved_sparse_graph_propagates_parent_edits_and_preserves_overrides(
        name in "[a-z]{1,12}", enabled in any::<bool>(),
    ) {
        let parent = format!("parent-{name}");
        let roles = json!([
            {"name": &parent, "system_prompt": &name,
                "write": !enabled, "tools": ["fs.read"],
                "permissions": [
                    {"id": "same", "tool": "fs.read", "effect": "allow"},
                    {"id": "keep", "tool": "fs.list", "effect": "allow"}
                ]},
            {"name": format!("child-{name}"), "extends": &parent,
                "mode": "merge", "permissions": [
                    {"id": "same", "tool": "fs.read", "effect": "deny"}
                ]},
            {"name": format!("override-{name}"), "extends": &parent,
                "write": false, "tools": []}
        ]);
        let parsed = config(roles.clone()).unwrap();
        let mut saved = serde_json::to_value(&parsed).unwrap();
        prop_assert_eq!(&saved["roles"], &roles);
        saved["roles"][0]["write"] = json!(enabled);
        saved["roles"][0]["tools"] = json!(["fs.list"]);
        saved["roles"][0]["system_prompt"] = json!(format!("new-{name}"));
        saved["roles"][0]["permissions"][1]["effect"] = json!("deny");
        let reloaded = AgentSettings::parse(&saved.to_string()).unwrap();
        prop_assert_eq!(reloaded.roles[1].write, enabled);
        prop_assert_eq!(&reloaded.roles[1].system_prompt,
            &format!("new-{name}"));
        prop_assert!(reloaded.roles[1].tools.contains(&"fs.list".into()));
        prop_assert!(!reloaded.roles[1].tools.contains(&"fs.read".into()));
        for rule in &reloaded.roles[1].permissions {
            prop_assert_eq!(&rule.effect, &magumu_run_controller::permission::Effect::Deny);
        }
        prop_assert!(!reloaded.roles[2].write);
        prop_assert!(reloaded.roles[2].tools.is_empty());
    }

    #[test]
    fn direct_parent_edits_sync_and_save_preserve_child_graph(
        name in "[a-z]{1,12}",
    ) {
        let parent = format!("parent-{name}");
        let mut parsed = config(json!([
            {"name": &parent, "tools": ["fs.read"]},
            {"name": format!("child-{name}"), "extends": &parent},
            {"name": format!("override-{name}"), "extends": &parent,
                "write": false, "tools": []}
        ])).unwrap();
        parsed.roles[0].write = true;
        parsed.roles[0].tools.push("fs.list".into());
        let saved = serde_json::to_value(&parsed).unwrap();
        prop_assert_eq!(&saved["roles"][1]["extends"], &json!(&parent));
        prop_assert!(saved["roles"][1].get("mode").is_none());
        prop_assert_eq!(&saved["roles"][0]["mode"], &json!("replace"));
        let reloaded = AgentSettings::parse(&saved.to_string()).unwrap();
        parsed.sync_role_declarations().unwrap();
        prop_assert_eq!(&parsed.roles, &reloaded.roles);
        prop_assert!(parsed.roles[1].write);
        prop_assert!(parsed.roles[1].tools.contains(&"fs.list".into()));
        prop_assert!(!parsed.roles[2].write);
        prop_assert!(parsed.roles[2].tools.is_empty());
        prop_assert_eq!(serde_json::to_value(&parsed).unwrap(), saved);
    }

    #[test]
    fn loaded_prompt_keeps_file_source_sparse(
        name in "[a-z]{1,12}",
    ) {
        let roles = json!([
            {"name": &name, "system_prompt_file": format!("{name}.md")}
        ]);
        let mut parsed = config(roles.clone()).unwrap();
        parsed.roles[0].system_prompt = format!("loaded-{name}");
        prop_assert_eq!(&serde_json::to_value(&parsed).unwrap()["roles"], &roles);
    }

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
            &magumu_run_controller::permission::Effect::Deny);
        prop_assert!(role.tools.contains(&"ctx_expand".into()));
        let raw: Vec<magumu_run_controller::roles::RawRole> =
            serde_json::from_value(roles).unwrap();
        let sources = magumu_run_controller::roles::resolve(&raw).unwrap();
        prop_assert_eq!(&sources[0].lineage,
            &vec!["Object".to_owned(), parent, child]);
        let encoded = serde_json::to_value(&resolved).unwrap();
        let restored = AgentSettings::parse(&encoded.to_string()).unwrap();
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
        let resolved = config(roles.clone()).unwrap();
        prop_assert_eq!(&serde_json::to_value(&resolved).unwrap()["roles"], &roles);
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
        let settings = AgentSettings::parse(&document.to_string()).unwrap();
        let directory = Directory::new(&settings.capabilities).unwrap();
        let selected = directory.resolve(&settings.roles[0]).unwrap();
        prop_assert!(!selected.contains("fs.read"));
        prop_assert!(!selected.contains("fs.list"));
        prop_assert!(selected.contains("ctx_expand"));
        prop_assert!(!settings.roles[0].allows(&selected, "fs.read",
            &magumu_run_controller::Permission::Read));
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
