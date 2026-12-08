//! 独立模型验证五层范围、字段分组与同层拒绝优先。
use super::*;
use crate::{
    AgentSettings, ApprovalPolicy, ApprovalSettings, Permission, ToolSpec,
};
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

/// 生成同层条件命中和未命中；反序只改变规则顺序。
fn scope_rules(
    value: u8,
    matched: bool,
    conditional: bool,
    reverse: bool,
) -> Vec<Rule> {
    let mut rules = rules(value);
    if conditional {
        for rule in &mut rules {
            rule.effect = if rule.effect == Effect::Deny {
                Effect::ConditionalDeny
            } else {
                Effect::ConditionalAllow
            };
            rule.condition = Some(Condition::All(vec![Field {
                path: vec!["arguments".into(), "matched".into()],
                normalize_path: false,
                test: FieldTest::Eq(Scalar::Boolean(matched)),
            }]));
        }
    }
    if reverse {
        rules.reverse();
    }
    rules
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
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
        matched in prop::array::uniform5(any::<bool>()),
        conditional in any::<bool>(),
        reverse in any::<bool>(),
    ) {
        check_scopes(scopes, matched, conditional, reverse);
    }

    #[test]
    fn nested_parent_types_and_unsigned_ids_match_reference(
        number in any::<u64>(),
        shape in 0_u8..9,
        test in 0_u8..4,
    ) {
        check_nested_scalar(number, shape, test);
    }
}

fn check_fields(
    fields: Vec<(u8, u8)>,
    text: String,
    number: u64,
    all: bool,
    deny: bool,
) {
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

fn check_scopes(
    scopes: [u8; 5],
    matched: [bool; 5],
    conditional: bool,
    reverse: bool,
) {
    let sets: Vec<_> = scopes
        .iter()
        .zip(matched)
        .map(|(scope, matched)| {
            scope_rules(*scope, matched, conditional, reverse)
        })
        .collect();
    let mut role = AgentSettings::demo().roles[0].clone();
    role.permissions = sets[2].clone();
    let policy = ApprovalPolicy {
        workspace: ApprovalSettings {
            permissions: sets[1].clone(),
            ..Default::default()
        },
        agents: std::collections::BTreeMap::from([(
            7,
            ApprovalSettings {
                permissions: sets[0].clone(),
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
        default_policy: Some(sets[4].clone()),
    };
    let matcher = PolicyMatcher::compile(&policy, &sets[3]).unwrap();
    let decision = matcher
        .decide(
            7,
            &role,
            &spec,
            &json!({"arguments": {"matched": true}}),
            std::path::Path::new("/tmp"),
            41,
        )
        .unwrap();
    let expected = scopes.iter().enumerate().position(|(index, value)| {
        *value != 0 && (!conditional || matched[index])
    });
    let names = ["agent", "workspace", "role", "user", "tool"];
    match (expected, decision) {
        (None, None) => {}
        (Some(index), Some(Decision::Deny(denied))) => {
            assert_ne!(scopes[index] & 2, 0);
            assert_eq!(denied.source.label(), names[index]);
            assert_eq!(denied.revision, 41);
            assert_eq!(denied.rule.as_deref(), Some("rule-2"));
        }
        (Some(index), Some(Decision::Allow { source, rule })) => {
            assert_eq!(scopes[index] & 2, 0);
            assert_eq!(source, names[index]);
            assert_eq!(rule.as_deref(), Some("rule-1"));
        }
        _ => panic!("scope oracle mismatch"),
    }
}

/// 数值由生成器提供，邻值使用环绕相加，保持整个 u64 域的差异。
fn check_nested_scalar(number: u64, shape: u8, test: u8) {
    let arguments = match shape {
        0 => json!({}),
        1 => json!({"nested": null}),
        2 => json!({"nested": true}),
        3 => json!({"nested": {}}),
        4 => json!({"nested": {"key": null}}),
        5 => json!({"nested": {"key": number}}),
        6 => json!({"nested": {"key": number.wrapping_add(1)}}),
        7 => json!({"nested": {"key": number.to_string()}}),
        _ => json!({"nested": []}),
    };
    let field_test = match test {
        0 => FieldTest::Missing,
        1 => FieldTest::Null,
        2 => FieldTest::Eq(Scalar::Unsigned(number)),
        _ => FieldTest::Enum(vec![Scalar::Unsigned(number)]),
    };
    let rule = Rule {
        id: "nested-scalar".into(),
        tool: "test.scope".into(),
        effect: Effect::ConditionalDeny,
        condition: Some(Condition::All(vec![Field {
            path: vec!["arguments".into(), "nested".into(), "key".into()],
            normalize_path: false,
            test: field_test,
        }])),
    };
    let expected = match test {
        0 => matches!(shape, 0 | 3),
        1 => shape == 4,
        _ => shape == 5,
    };
    let actual = CompiledRules::compile(&[rule])
        .unwrap()
        .matches(
            "test.scope",
            &json!({"arguments": arguments}),
            std::path::Path::new("/tmp"),
        )
        .unwrap();
    assert_eq!(actual.is_some(), expected);
}
