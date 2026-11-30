//! 生成角色配置、字段组合和公开 DTO，校验严格边界与默认等价性。
use composition_compat::ComponentValue;
use magumu_agent::{Config, Role, permission::*};
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #[test]
    fn permissions_preserve_capability_selection_and_hard_flags(
        flags in prop::array::uniform4(any::<bool>()),
    ) {
        let [selected, write, execute, manage] = flags;
        let mut role = Config::demo().roles[0].clone();
        role.tools = if selected {
            vec!["test.tool".into()]
        } else {
            vec![]
        };
        role.capabilities.clear();
        role.write = write;
        role.execute = execute;
        role.manage = manage;
        role.permissions = vec![Rule {
            id: "allow-selected".into(),
            tool: "test.tool".into(),
            effect: Effect::Allow,
            condition: None,
        }];
        let selection = magumu_agent::capability::Directory::new(&[])
            .unwrap()
            .resolve(&role)
            .unwrap();
        for (permission, expected) in [
            (magumu_agent::Permission::Read, true),
            (magumu_agent::Permission::Write, write),
            (magumu_agent::Permission::Execute, execute),
            (magumu_agent::Permission::Manage, manage),
        ] {
            prop_assert_eq!(
                role.allows(&selection, "test.tool", &permission),
                selected && expected,
            );
        }
    }

    #[test]
    fn role_rules_roundtrip_and_match_generated_fields(
        key in "[a-z]{1,12}",
        value in "[a-zA-Z0-9]{0,32}",
        flags in prop::array::uniform8(any::<bool>()),
    ) {
        check_roundtrip(key, value, flags);
    }

    #[test]
    fn omitted_rules_equal_empty_and_unknown_nested_fields_fail(
        unknown in "unknown_[a-z]{1,20}",
        name in "[a-z]{1,20}",
    ) {
        check_strict_role(unknown, name);
    }
}

fn check_roundtrip(key: String, value: String, flags: [bool; 8]) {
    let [
        denied,
        conditional,
        use_regex,
        all,
        write,
        execute,
        manage,
        confirm,
    ] = flags;
    let field = Field {
        path: vec!["arguments".into(), key.clone()],
        normalize_path: false,
        test: if use_regex {
            FieldTest::Regex(format!("^{}$", regex::escape(&value)))
        } else {
            FieldTest::Eq(Scalar::String(value.clone()))
        },
    };
    let rule = Rule {
        id: format!("rule-{key}"),
        tool: "test.tool".into(),
        effect: match (conditional, denied) {
            (true, true) => Effect::ConditionalDeny,
            (true, false) => Effect::ConditionalAllow,
            (false, true) => Effect::Deny,
            (false, false) => Effect::Allow,
        },
        condition: conditional.then(|| {
            if all {
                Condition::All(vec![field.clone()])
            } else {
                Condition::Any(vec![field.clone()])
            }
        }),
    };
    let mut role = Config::demo().roles[0].clone();
    role.permissions = vec![rule.clone()];
    role.write = write;
    role.execute = execute;
    role.manage = manage;
    role.confirm_write = confirm;
    role.validate().unwrap();
    let json = serde_json::to_value(&role).unwrap();
    let from_json: Role = serde_json::from_value(json.clone()).unwrap();
    let from_wire = Role::from_value(role.into_value().unwrap()).unwrap();
    assert_eq!(serde_json::to_value(from_json).unwrap(), json.clone());
    assert_eq!(serde_json::to_value(from_wire).unwrap(), json);
    let compiled = CompiledRules::compile(&[rule]).unwrap();
    let input = json!({"arguments": {key: value}});
    let matched = compiled
        .matches("test.tool", &input, std::path::Path::new("/tmp"))
        .unwrap()
        .unwrap();
    assert_eq!(matched.denied, denied);
    assert!(
        compiled
            .matches("other.tool", &input, std::path::Path::new("/tmp"))
            .unwrap()
            .is_none()
    );
}

fn check_strict_role(unknown: String, name: String) {
    let mut value = json!({
        "name": name,
        "system_prompt": "generated role",
        "tools": ["fs.read"],
    });
    let omitted: Role = serde_json::from_value(value.clone()).unwrap();
    assert!(omitted.permissions.is_empty());
    value["permissions"] = json!([]);
    let empty: Role = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(omitted).unwrap(),
        serde_json::to_value(empty).unwrap()
    );
    value["permissions"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<Role>(value.clone()).is_err());
    let rule = json!({
        "id": "deny",
        "tool": "fs.read",
        "effect": "deny",
    });
    value["permissions"] = json!([rule]);
    value["permissions"][0][&unknown] = json!(true);
    assert!(serde_json::from_value::<Role>(value.clone()).is_err());
    value["permissions"] = json!([]);
    value[&unknown] = json!(true);
    assert!(serde_json::from_value::<Role>(value).is_err());
}

#[test]
fn schema_publishes_role_rule_defaults_and_checked_examples() {
    let schema = magumu_agent::config::declarations::agent_schema();
    let role = &schema["definitions"]["Role"];
    assert_eq!(role["properties"]["permissions"]["default"], json!([]));
    assert_eq!(role["additionalProperties"], false);
    let examples = role["properties"]["permissions"]["examples"]
        .as_array()
        .unwrap();
    assert!(!examples.is_empty());
    for example in examples {
        let rules: Vec<Rule> = serde_json::from_value(example.clone()).unwrap();
        CompiledRules::compile(&rules).unwrap();
    }
}
