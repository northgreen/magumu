//! 递归引用和组合Schema下，选择值原子替换、外层普通对象保留未修改字段。
use composition_config::Definition;
use proptest::prelude::*;
use serde_json::{Value, json};

fn layer(key: &str, nested: Value) -> Value {
    json!({
        "description": "普通配置层",
        "type": "object",
        "properties": {
            (key): nested,
            "kept": {"description": "保留值", "type": "integer"}
        },
        "additionalProperties": false
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn local_references_preserve_atomic_selection_through_nested_maps(
        names in proptest::collection::vec("branch[a-z/~]{1,6}", 1..6),
        old_value in any::<i64>(),
        new_value in ".{0,24}",
        wrapped in any::<bool>(),
        any_of in any::<bool>(),
    ) {
        let choice = json!({
            "description": "互斥选择值",
            (if any_of { "anyOf" } else { "oneOf" }): [
                {
                    "type": "object", "required": ["a"],
                    "properties": {"a": {"description": "整数分支", "type": "integer"}},
                    "additionalProperties": false
                },
                {
                    "type": "object", "required": ["b"],
                    "properties": {"b": {"description": "文本分支", "type": "string"}},
                    "additionalProperties": false
                }
            ]
        });
        let reference = json!({"description": "引用选择", "$ref": "#/$defs/choice"});
        let mut schema = if wrapped {
            json!({"description": "复合约束", "allOf": [reference, {"minProperties": 1}]})
        } else {
            reference
        };
        let mut old = json!({"a": old_value});
        let mut update = json!({"b": new_value});
        let mut expected = update.clone();
        for name in names.iter().rev() {
            schema = layer(name, schema);
            old = json!({(name): old, "kept": old_value});
            update = json!({(name): update});
            expected = json!({(name): expected, "kept": old_value});
        }
        schema["$defs"] = json!({"choice": choice});
        let policy = Definition::new("test.generated_merge_selection", schema)
            .unwrap().compile().unwrap().merge_policy();
        policy.merge(&mut old, update.clone());
        prop_assert_eq!(&old, &expected);
        policy.merge(&mut old, update);
        prop_assert_eq!(old, expected);
    }
}
