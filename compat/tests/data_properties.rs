//! 开放数据树的独立数值/嵌套不变量；能力调用与回执仍由原集成测试覆盖。
use composition_compat::{ComponentValue, Data, Value, ValueMap};
use proptest::prelude::*;
use std::collections::BTreeMap;

fn finite_float() -> impl Strategy<Value = f64> {
    any::<u64>().prop_filter_map("finite float bits", |bits| {
        let value = f64::from_bits(bits);
        value.is_finite().then_some(value)
    })
}

fn data() -> impl Strategy<Value = Data> {
    let leaf = prop_oneof![
        Just(Data::Null),
        any::<bool>().prop_map(Data::Bool),
        any::<i64>().prop_map(Data::Integer),
        any::<u64>().prop_map(Data::Unsigned),
        finite_float().prop_map(Data::Float),
        ".{0,24}".prop_map(Data::String),
        proptest::collection::vec(any::<u8>(), 0..64).prop_map(Data::Bytes),
    ];
    leaf.prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..8).prop_map(Data::List),
            proptest::collection::btree_map(".{0,12}", inner, 0..8)
                .prop_map(Data::Map),
        ]
    })
}

fn exactly_equal(left: &Data, right: &Data) -> bool {
    match (left, right) {
        (Data::Float(a), Data::Float(b)) => a.to_bits() == b.to_bits(),
        (Data::List(a), Data::List(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| exactly_equal(a, b))
        }
        (Data::Map(a), Data::Map(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, a)| {
                    b.get(key).is_some_and(|b| exactly_equal(a, b))
                })
        }
        _ => left == right,
    }
}

/// JSON 数字保留值；非负有符号整数在读取时归一化为 Unsigned。
fn json_expected(value: &Data) -> Option<Data> {
    Some(match value {
        Data::Integer(value) if *value >= 0 => Data::Unsigned(*value as u64),
        Data::List(values) => {
            Data::List(values.iter().map(json_expected).collect::<Option<_>>()?)
        }
        Data::Map(values) => {
            let mut output = BTreeMap::new();
            for (key, value) in values {
                output.insert(key.clone(), json_expected(value)?);
            }
            Data::Map(output)
        }
        Data::Bytes(_) => return None,
        value => value.clone(),
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn value_roundtrip_preserves_every_variant_and_float_bits(input in data()) {
        let wire = input.clone().into_value().unwrap();
        let restored = Data::from_value(wire).unwrap();
        prop_assert!(exactly_equal(&input, &restored));
    }

    #[test]
    fn json_boundary_normalizes_integer_kind_and_rejects_nested_bytes(input in data()) {
        let expected = json_expected(&input);
        match (input.into_json(), expected) {
            (Ok(value), Some(expected)) => {
                let restored = Data::from_json(value).unwrap();
                prop_assert!(exactly_equal(&expected, &restored));
            }
            (Err(_), None) => {}
            (actual, expected) => {
                prop_assert!(false, "JSON boundary mismatch: {actual:?}, {expected:?}");
            }
        }
    }

    #[test]
    fn nominal_values_are_rejected_at_any_generated_depth(
        depth in 0usize..16,
        name in ".{0,16}",
        variant in any::<bool>(),
    ) {
        let mut value = if variant {
            Value::Variant {
                type_name: name,
                case: "case".into(),
                value: Box::new(Value::Null),
            }
        } else {
            Value::Record { type_name: name, fields: ValueMap::new() }
        };
        for _ in 0..depth {
            value = Value::List(vec![value]);
        }
        prop_assert!(Data::from_value(value).is_err());
    }

    #[test]
    fn map_keys_never_become_protocol_tags(input in data()) {
        let input = Data::Map(BTreeMap::from([
            ("type_name".into(), Data::String("fabricated.Interface".into())),
            ("kind".into(), input),
        ]));
        let restored = Data::from_value(input.clone().into_value().unwrap()).unwrap();
        prop_assert!(exactly_equal(&input, &restored));
    }
}
