//! 随机输入只产生结构化诊断；不能panic或把配置原值拼进错误文本。
use composition_config::{CompiledDefinition, Definition};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::OnceLock;

fn schema() -> &'static CompiledDefinition {
    static SCHEMA: OnceLock<CompiledDefinition> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        Definition::new(
            "test.properties",
            json!({
                "description":"输入边界", "type":"object", "additionalProperties":false,
                "properties":{"count":{"description":"正整数数量", "type":"integer", "minimum":1}},
                "required":["count"]
            }),
        )
        .unwrap()
        .compile()
        .unwrap()
    })
}
fn input() -> impl Strategy<Value = Value> {
    let scalar = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|value| json!(value)),
        ".{0,64}".prop_map(Value::String),
    ];
    scalar.prop_recursive(4, 64, 8, |child| {
        prop_oneof![
            proptest::collection::vec(child.clone(), 0..8)
                .prop_map(Value::Array),
            proptest::collection::btree_map("[a-z/~]{0,12}", child, 0..8)
                .prop_map(|values| Value::Object(values.into_iter().collect())),
        ]
    })
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn arbitrary_values_return_diagnostics_instead_of_panicking(value in input()) {
        let result = schema().validate(&value);
        if result.is_ok() {
            prop_assert!(value.is_object());
            prop_assert!(value["count"].as_i64().is_some_and(|count| count >= 1));
            prop_assert_eq!(value.as_object().unwrap().len(), 1);
        }
    }
    #[test]
    fn invalid_private_values_do_not_appear_in_diagnostics(suffix in ".{0,64}") {
        let private = format!("PRIVATE_VALUE_{suffix}");
        let error = schema().validate(&json!({"count":private})).unwrap_err();
        prop_assert!(!error.to_string().contains(&private));
    }
}
