//! 属性测试合成语义，不把固定主题路径当作配置系统的特殊规则。
use composition_config::{Definition, MergePolicy};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::OnceLock};

fn policy() -> &'static MergePolicy {
    static POLICY: OnceLock<MergePolicy> = OnceLock::new();
    POLICY.get_or_init(|| Definition::new("test.merge", json!({
        "description":"合成规则", "type":"object", "properties":{
            "entries":{"description":"整体替换的数组", "type":"array", "items":{"type":"integer"}},
            "groups":{"description":"无关业务中的选择值", "type":"object", "additionalProperties":{
                "description":"不可拆分的分支", "oneOf":[
                    {"type":"object", "properties":{"style":{"description":"样式", "type":"integer"}},
                        "required":["style"], "additionalProperties":false},
                    {"type":"object", "properties":{"link":{"description":"链接", "type":"string"}},
                        "required":["link"], "additionalProperties":false}
                ]
            }},
            "values":{"description":"普通对象", "type":"object", "additionalProperties":{"type":"integer"}}
        }, "additionalProperties":false
    })).unwrap().compile().unwrap().merge_policy())
}

#[test]
fn additional_allof_constraints_do_not_hide_a_selection_value() {
    let schema = json!({
        "description":"组合约束", "type":"object", "properties":{
            "value":{"description":"选择值", "allOf":[{
                "oneOf":[
                    {"type":"object", "additionalProperties":false,
                     "properties":{"a":{"description":"整数分支", "type":"integer"}}, "required":["a"]},
                    {"type":"object", "additionalProperties":false,
                     "properties":{"b":{"description":"文本分支", "type":"string"}}, "required":["b"]}
                ]
            }, {"minProperties":1}]}
        }
    });
    let policy = Definition::new("test.allof", schema)
        .unwrap()
        .compile()
        .unwrap()
        .merge_policy();
    let mut value = json!({"value":{"a":1}});
    policy.merge(&mut value, json!({"value":{"b":"new"}}));
    assert_eq!(value, json!({"value":{"b":"new"}}));
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn arrays_replace_instead_of_concatenating(
        old in proptest::collection::vec(any::<i64>(), 0..32),
        new in proptest::collection::vec(any::<i64>(), 0..32)
    ) {
        let mut base = json!({"entries":old});
        policy().merge(&mut base, json!({"entries":new}));
        prop_assert_eq!(&base["entries"], &json!(new));
    }
    #[test]
    fn selection_values_replace_without_retaining_the_previous_branch(
        style in any::<i64>(), link in ".{0,40}", name in "[a-z/~]{1,12}"
    ) {
        let mut base = json!({"groups":{(name.clone()):{"style":style}}});
        policy().merge(&mut base, json!({"groups":{(name.clone()):{"link":link}}}));
        prop_assert_eq!(&base["groups"][&name], &json!({"link":link}));
        let segment = name.replace('~', "~0").replace('/', "~1");
        let pointer = format!("/groups/{segment}");
        prop_assert!(policy().is_atomic(&pointer));
    }
    #[test]
    fn ordinary_maps_preserve_unmodified_fields(
        old in proptest::collection::btree_map("[a-z/~]{1,12}", any::<i64>(), 0..24),
        new in proptest::collection::btree_map("[a-z/~]{1,12}", any::<i64>(), 0..24)
    ) {
        let mut expected: BTreeMap<_, _> = old.clone();
        expected.extend(new.clone());
        let mut base = json!({"values":old});
        policy().merge(&mut base, json!({"values":new}));
        prop_assert_eq!(&base["values"], &json!(expected));
    }
    #[test]
    fn explicit_null_remains_an_explicit_value(value in any::<i64>()) {
        let mut base = json!({"values":{"key":value}});
        policy().merge(&mut base, json!({"values":null}));
        prop_assert_eq!(&base["values"], &Value::Null);
    }
}
