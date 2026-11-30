//! 独立模型验证五层范围、字段分组与同层拒绝优先。
use super::*;
use crate::{ApprovalPolicy, ApprovalSettings, Config, Permission, ToolSpec};
use proptest::prelude::*;
use serde_json::json;

fn rules(value: u8) -> Vec<Rule> {
    let mut rules = vec![];
    for (bit, effect) in [(1, Effect::Allow), (2, Effect::Deny)] {
        if value & bit != 0 {
            rules.push(Rule {
                id: format!("rule-{bit}"),
                tool: "test.scope".into(),
                effect,
                condition: None,
            });
        }
    }
    rules
}

proptest! {
    #[test]
    fn generated_field_groups_match_independent_scalar_model(
        fields in prop::collection::vec((0_u8..5, 0_u8..4), 1..8),
        text in "[a-z]{1,16}",
        number in any::<u64>(),
        all in any::<bool>(),
        deny in any::<bool>(),
    ) {
        check_fields(fields, text, number, all, deny);
    }

    #[test]
    fn scope_precedence_equals_first_matching_scope(
        scopes in prop::array::uniform5(0_u8..4),
        reverse in any::<bool>(),
    ) {
        check_scopes(scopes, reverse);
    }
}

fn check_fields(fields: Vec<(u8, u8)>, text: String, number: u64, all: bool, deny: bool) {
    let mut arguments = serde_json::Map::new();
    let mut expected = vec![];
    let mut conditions = vec![];
    for (index, (test, value)) in fields.iter().enumerate() {
        let key = format!("field-{index}");
        let datum = match value {
            0 => None,
            1 => Some(serde_json::Value::Null),
            2 => Some(json!(number)),
            _ => Some(json!(text)),
        };
        if let Some(value) = datum {
            arguments.insert(key.clone(), value);
        }
        expected.push(match test {
            0 => *value == 0,
            1 => *value == 1,
            _ => *value == 3,
        });
        let test = match test {
            0 => FieldTest::Missing,
            1 => FieldTest::Null,
            2 => FieldTest::Eq(Scalar::String(text.clone())),
            3 => FieldTest::Regex(format!("^{}$", regex::escape(&text))),
            _ => FieldTest::Enum(vec![Scalar::String(text.clone())]),
        };
        conditions.push(Field {
            path: vec!["arguments".into(), key],
            normalize_path: false,
            test,
        });
    }
    let expected = if all {
        expected.iter().all(|matched| *matched)
    } else {
        expected.iter().any(|matched| *matched)
    };
    let rule = Rule {
        id: "generated-fields".into(),
        tool: "test.scope".into(),
        effect: if deny {
            Effect::ConditionalDeny
        } else {
            Effect::ConditionalAllow
        },
        condition: Some(if all {
            Condition::All(conditions)
        } else {
            Condition::Any(conditions)
        }),
    };
    let compiled = CompiledRules::compile(&[rule]).unwrap();
    let decision = compiled
        .matches(
            "test.scope",
            &json!({"arguments": arguments}),
            std::path::Path::new("/tmp"),
        )
        .unwrap();
    assert_eq!(decision.is_some(), expected);
    if let Some(matched) = decision {
        assert_eq!(matched.denied, deny);
    }
}

fn check_scopes(scopes: [u8; 5], reverse: bool) {
    let mut role = Config::demo().roles[0].clone();
    role.permissions = rules(scopes[2]);
    if reverse {
        role.permissions.reverse();
    }
    let policy = ApprovalPolicy {
        workspace: ApprovalSettings {
            permissions: rules(scopes[1]),
            ..Default::default()
        },
        agents: std::collections::BTreeMap::from([(
            7,
            ApprovalSettings {
                permissions: rules(scopes[0]),
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    let spec = ToolSpec {
        name: "test.scope".into(),
        description: "生成作用域".into(),
        input: json!({"type": "object"}),
        output: json!({"type": "object"}),
        generation: 1,
        permission: Permission::Read,
        parallel: true,
        default_policy: Some(rules(scopes[4])),
    };
    let matcher = PolicyMatcher::compile(&policy, &rules(scopes[3])).unwrap();
    let decision = matcher
        .decide(
            7,
            &role,
            &spec,
            &json!({}),
            std::path::Path::new("/tmp"),
            41,
        )
        .unwrap();
    let expected = scopes.iter().position(|value| *value != 0);
    let names = ["agent", "workspace", "role", "user", "tool"];
    match (expected, decision) {
        (None, None) => {}
        (Some(index), Some(Decision::Deny(denied))) => {
            assert_ne!(scopes[index] & 2, 0);
            assert_eq!(denied.source.label(), names[index]);
            assert_eq!(denied.revision, 41);
        }
        (Some(index), Some(Decision::Allow { source, .. })) => {
            assert_eq!(scopes[index] & 2, 0);
            assert_eq!(source, names[index]);
        }
        _ => panic!("scope oracle mismatch"),
    }
}
