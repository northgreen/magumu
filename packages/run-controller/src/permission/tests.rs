use super::*;
use serde_json::json;
fn rule(effect: Effect, test: FieldTest) -> Rule {
    Rule {
        id: "test".into(),
        tool: "test.tool".into(),
        effect,
        condition: Some(Condition::All(vec![Field {
            path: vec!["arguments".into(), "path".into()],
            normalize_path: false,
            test,
        }])),
    }
}
#[test]
fn missing_null_wrong_type_are_distinct() {
    for (test, expected) in [
        (FieldTest::Missing, [true, false, false, false]),
        (FieldTest::Null, [false, true, false, false]),
        (
            FieldTest::Eq(Scalar::String("ok".into())),
            [false, false, false, true],
        ),
        (FieldTest::Regex("^ok$".into()), [false, false, false, true]),
    ] {
        let compiled =
            CompiledRules::compile(&[rule(Effect::ConditionalDeny, test)])
                .unwrap();
        for (input, expected) in [
            json!({}),
            json!({"path":null}),
            json!({"path":42}),
            json!({"path":"ok"}),
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(
                compiled
                    .matches(
                        "test.tool",
                        &json!({"arguments":input}),
                        std::path::Path::new("/tmp")
                    )
                    .unwrap()
                    .is_some(),
                expected
            );
        }
    }
}
#[test]
fn same_scope_denial_wins_and_unmatched_continues() {
    let mut allow = rule(Effect::Allow, FieldTest::Missing);
    allow.id = "allow".into();
    allow.condition = None;
    let deny = rule(Effect::ConditionalDeny, FieldTest::Regex("secret".into()));
    let compiled = CompiledRules::compile(&[allow, deny]).unwrap();
    assert!(
        compiled
            .matches(
                "test.tool",
                &json!({"arguments":{"path":"secret"}}),
                std::path::Path::new("/tmp")
            )
            .unwrap()
            .unwrap()
            .denied
    );
    assert!(
        !compiled
            .matches(
                "test.tool",
                &json!({"arguments":{"path":"safe"}}),
                std::path::Path::new("/tmp")
            )
            .unwrap()
            .unwrap()
            .denied
    );
    assert!(
        compiled
            .matches("other", &json!({}), std::path::Path::new("/tmp"))
            .unwrap()
            .is_none()
    );
}
#[test]
fn invalid_rules_fail_at_compile_boundary() {
    for test in [
        FieldTest::Regex("[".into()),
        FieldTest::Enum(vec![]),
        FieldTest::Regex("a".repeat(4097)),
    ] {
        assert!(
            CompiledRules::compile(&[rule(Effect::ConditionalAllow, test)])
                .is_err()
        );
    }
    assert!(
        CompiledRules::compile(&[rule(Effect::Allow, FieldTest::Missing)])
            .is_err()
    );
}

#[test]
fn canonical_builtin_paths_cannot_be_hidden_behind_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("secret"), "data").unwrap();
    let mut rule = rule(
        Effect::ConditionalDeny,
        FieldTest::Eq(Scalar::String(
            root.join("secret").to_str().unwrap().into(),
        )),
    );
    rule.tool = "fs.read".into();
    let compiled = CompiledRules::compile(&[rule]).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("secret"), root.join("alias"))
            .unwrap();
        assert!(
            compiled
                .matches(
                    "fs.read",
                    &json!({"arguments":{"path":"alias"}}),
                    &root
                )
                .unwrap()
                .unwrap()
                .denied
        );
        std::os::unix::fs::symlink("/", root.join("escape")).unwrap();
        assert!(
            compiled
                .matches(
                    "fs.read",
                    &json!({"arguments":{"path":"escape/etc"}}),
                    &root
                )
                .is_err()
        );
    }
    assert!(
        compiled
            .matches(
                "fs.read",
                &json!({"arguments":{"path":"../secret"}}),
                &root
            )
            .is_err()
    );
}

#[test]
fn large_integer_ids_remain_exact_and_float_rounding_cannot_grant() {
    let expected = 9_007_199_254_740_993_u64;
    let compiled = CompiledRules::compile(&[rule(
        Effect::ConditionalAllow,
        FieldTest::Eq(Scalar::Unsigned(expected)),
    )])
    .unwrap();
    for (number, matches) in [(expected, true), (expected - 1, false)] {
        assert_eq!(
            compiled
                .matches(
                    "test.tool",
                    &json!({"arguments":{"path":number}}),
                    std::path::Path::new("/tmp")
                )
                .unwrap()
                .is_some(),
            matches
        );
    }
    assert!(
        CompiledRules::compile(&[rule(
            Effect::ConditionalAllow,
            FieldTest::Eq(Scalar::Number(expected as f64))
        )])
        .is_err()
    );
}

#[test]
fn missing_parent_and_wrong_parent_type_have_distinct_results() {
    let mut candidate = rule(Effect::ConditionalAllow, FieldTest::Missing);
    candidate.condition = Some(Condition::All(vec![Field {
        path: vec!["arguments".into(), "nested".into(), "key".into()],
        normalize_path: false,
        test: FieldTest::Missing,
    }]));
    let rules = CompiledRules::compile(&[candidate]).unwrap();
    for (arguments, expected) in [
        (json!({}), true),
        (json!({"nested":{}}), true),
        (json!({"nested":null}), false),
        (json!({"nested":42}), false),
    ] {
        assert_eq!(
            rules
                .matches(
                    "test.tool",
                    &json!({"arguments":arguments}),
                    std::path::Path::new("/tmp")
                )
                .unwrap()
                .is_some(),
            expected
        );
    }
}
