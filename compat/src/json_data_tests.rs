//! 显式 JSON 路径与原双阶段转换的性质对照。
use crate::{ComponentValue, Data, Error, Value};
use proptest::prelude::*;
use serde_json::Value as Json;

fn json_tree() -> BoxedStrategy<Json> {
    let finite = any::<f64>().prop_filter("有限浮点", |v| v.is_finite());
    prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::Bool),
        any::<u64>().prop_map(|v| Json::Number(v.into())),
        any::<i64>().prop_map(|v| Json::Number(v.into())),
        finite.prop_map(|v| Json::Number(
            serde_json::Number::from_f64(v).unwrap()
        )),
        any::<String>().prop_map(Json::String),
    ]
    .prop_recursive(12, 256, 10, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..10)
                .prop_map(Json::Array),
            proptest::collection::btree_map(any::<String>(), inner, 0..10)
                .prop_map(|fields| Json::Object(fields.into_iter().collect())),
        ]
    })
    .boxed()
}

fn nested_value(mut value: Value, depth: usize) -> Value {
    for _ in 0..depth {
        value = Value::List(vec![value]);
    }
    value
}

fn invalid_value() -> BoxedStrategy<Value> {
    prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..64).prop_map(Value::Bytes),
        Just(Value::Float(f64::NAN)),
        Just(Value::Float(f64::INFINITY)),
        Just(Value::Float(f64::NEG_INFINITY)),
        any::<String>().prop_map(|type_name| Value::Record {
            type_name,
            fields: Default::default(),
        }),
        (any::<String>(), any::<String>()).prop_map(|(type_name, case)| {
            Value::Variant {
                type_name,
                case,
                value: Box::new(Value::Null),
            }
        }),
        (65usize..70).prop_map(|depth| nested_value(Value::Null, depth)),
    ]
    .prop_recursive(3, 32, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 1..4)
                .prop_map(Value::List),
            proptest::collection::btree_map(any::<String>(), inner, 1..4)
                .prop_map(|fields| Value::Map(fields.into())),
        ]
    })
    .boxed()
}

fn assert_decode_matches(value: Value) {
    let expected = Data::from_value(value.clone()).and_then(Data::into_json);
    assert_eq!(Data::json_from_value(value), expected);
}

fn assert_values_equal(actual: &Value, expected: &Value) {
    // Value 含能力，未实现 PartialEq；逐分支严格比较纯数据目标树。
    match (actual, expected) {
        (Value::Null, Value::Null) => {}
        (Value::Bool(a), Value::Bool(b)) => assert_eq!(a, b),
        (Value::Integer(a), Value::Integer(b)) => assert_eq!(a, b),
        (Value::Unsigned(a), Value::Unsigned(b)) => assert_eq!(a, b),
        (Value::Float(a), Value::Float(b)) => assert_eq!(a, b),
        (Value::String(a), Value::String(b)) => assert_eq!(a, b),
        (Value::List(a), Value::List(b)) => {
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                assert_values_equal(a, b);
            }
        }
        (Value::Map(a), Value::Map(b)) => {
            assert_eq!(a.len(), b.len());
            for ((ka, a), (kb, b)) in a.iter().zip(b.iter()) {
                assert_eq!(ka, kb);
                assert_values_equal(a, b);
            }
        }
        _ => panic!("JSON 目标树的值种类不同"),
    }
}

proptest! {
    #[test]
    fn json_codec_matches_legacy(value in json_tree()) {
        let expected = Data::from_json(value.clone())
            .unwrap().into_value().unwrap();
        let actual = Data::json_into_value(value).unwrap();
        assert_values_equal(&actual, &expected);
        let canonical = Data::from_value(expected)
            .unwrap().into_json().unwrap();
        prop_assert_eq!(Data::json_from_value(actual), Ok(canonical));
    }

    #[test]
    fn invalid_trees_preserve_complete_errors(value in invalid_value()) {
        assert_decode_matches(value);
    }

    #[test]
    fn bytes_defer_to_data_errors(
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
        text in any::<String>(),
    ) {
        let record = Value::Record {
            type_name: text.clone(),
            fields: Default::default(),
        };
        let variant = Value::Variant {
            type_name: text.clone(),
            case: text.clone(),
            value: Box::new(Value::Null),
        };
        for invalid in [
            record, variant, Value::Float(f64::NAN),
            Value::Float(f64::INFINITY), nested_value(Value::Null, 65),
        ] {
            for reverse in [false, true] {
                let mut pair = vec![
                    Value::Bytes(bytes.clone()), invalid.clone(),
                ];
                if reverse {
                    pair.reverse();
                }
                assert_decode_matches(Value::List(pair.clone()));
                assert_decode_matches(Value::Map([
                    (format!("a{text}"), pair.remove(0)),
                    (format!("b{text}"), pair.remove(0)),
                ].into()));
            }
        }
    }

    #[test]
    fn depth_limit_matches_legacy(depth in 63usize..68) {
        assert_decode_matches(nested_value(Value::Null, depth));
        let mut json = Json::Null;
        for _ in 0..depth {
            json = Json::Array(vec![json]);
        }
        let expected = Data::from_json(json.clone())
            .and_then(ComponentValue::into_value);
        match (Data::json_into_value(json), expected) {
            (Ok(actual), Ok(expected)) => {
                assert_values_equal(&actual, &expected);
            }
            (Err(actual), Err(expected)) => prop_assert_eq!(actual, expected),
            _ => prop_assert!(false, "深度检查结果不同"),
        }
    }
}

#[test]
fn data_shape_remains_dynamic() {
    assert_eq!(Data::shape(&mut Default::default()), crate::Shape::Dynamic);
    assert_eq!(
        Data::json_from_value(Value::Bytes(vec![])),
        Err(Error::ValueType("JSON has no bytes type")),
    );
}
