use super::*;
use composition_compat::{
    Contract, Error, InterfaceId, Method, Shape, Value as WireValue,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

#[derive(ComponentValue)]
#[component_value(name = "agent.tool_spec", version = 2)]
struct WireSpec {
    default_policy: Option<Vec<crate::permission::Rule>>,
    name: String,
    description: String,
    input: Data,
    output: Data,
    generation: u64,
    permission: ToolCategory,
    parallel: bool,
}

fn old_encode(spec: ToolSpec) -> composition_compat::Result<WireValue> {
    WireSpec {
        default_policy: spec.default_policy,
        name: spec.name,
        description: spec.description,
        input: Data::from_json(spec.input)?,
        output: Data::from_json(spec.output)?,
        generation: spec.generation,
        permission: spec.permission,
        parallel: spec.parallel,
    }
    .into_value()
}

fn old_decode(value: WireValue) -> composition_compat::Result<ToolSpec> {
    let wire = WireSpec::from_value(value)?;
    Ok(ToolSpec {
        default_policy: wire.default_policy,
        name: wire.name,
        description: wire.description,
        input: wire.input.into_json()?,
        output: wire.output.into_json()?,
        generation: wire.generation,
        permission: wire.permission,
        parallel: wire.parallel,
    })
}

fn json_tree() -> BoxedStrategy<Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|v| Value::Number(v.into())),
        any::<u64>().prop_map(|v| Value::Number(v.into())),
        (-1.0e100f64..1.0e100f64).prop_map(|v| {
            Value::Number(serde_json::Number::from_f64(v).unwrap())
        }),
        ".{0,24}".prop_map(Value::String),
    ]
    .prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map(".{0,16}", inner, 0..8)
                .prop_map(|v| Value::Object(v.into_iter().collect())),
        ]
    })
    .boxed()
}

fn specs() -> impl Strategy<Value = ToolSpec> {
    (
        json_tree(),
        json_tree(),
        ".{0,24}",
        ".{0,32}",
        any::<u64>(),
        any::<bool>(),
        0u8..4,
        any::<bool>(),
    )
        .prop_map(
            |(
                input,
                output,
                name,
                description,
                generation,
                parallel,
                category,
                policy,
            )| ToolSpec {
                default_policy: policy.then(Vec::new),
                name: format!("tool_{name}"),
                description: format!("描述_{description}"),
                input,
                output,
                generation,
                parallel,
                permission: match category {
                    0 => ToolCategory::Read,
                    1 => ToolCategory::Write,
                    2 => ToolCategory::Execute,
                    _ => ToolCategory::Manage,
                },
            },
        )
}

// 逐分支比较，保留整数符号和浮点位模式。
fn same_wire(left: &WireValue, right: &WireValue) -> bool {
    match (left, right) {
        (WireValue::Null, WireValue::Null) => true,
        (WireValue::Bool(a), WireValue::Bool(b)) => a == b,
        (WireValue::Integer(a), WireValue::Integer(b)) => a == b,
        (WireValue::Unsigned(a), WireValue::Unsigned(b)) => a == b,
        (WireValue::Float(a), WireValue::Float(b)) => {
            a.to_bits() == b.to_bits()
        }
        (WireValue::String(a), WireValue::String(b)) => a == b,
        (WireValue::Bytes(a), WireValue::Bytes(b)) => a == b,
        (WireValue::List(a), WireValue::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_wire(a, b))
        }
        (WireValue::Map(a), WireValue::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, a), (kb, b))| ka == kb && same_wire(a, b))
        }
        (
            WireValue::Record {
                type_name: a,
                fields: af,
            },
            WireValue::Record {
                type_name: b,
                fields: bf,
            },
        ) => {
            a == b
                && same_wire(
                    &WireValue::Map(af.clone()),
                    &WireValue::Map(bf.clone()),
                )
        }
        (
            WireValue::Variant {
                type_name: a,
                case: ac,
                value: av,
            },
            WireValue::Variant {
                type_name: b,
                case: bc,
                value: bv,
            },
        ) => a == b && ac == bc && same_wire(av, bv),
        _ => false,
    }
}

fn compare_decode(value: WireValue) {
    match (old_decode(value.clone()), ToolSpec::from_value(value)) {
        (Ok(old), Ok(new)) => assert_eq!(new, old),
        (Err(old), Err(new)) => {
            assert_eq!(
                std::mem::discriminant(&new),
                std::mem::discriminant(&old)
            );
            assert_eq!(format!("{new:?}"), format!("{old:?}"));
        }
        (old, new) => panic!("decode mismatch: old={old:?}, new={new:?}"),
    }
}

fn replace_schemas(
    spec: &ToolSpec,
    input: WireValue,
    output: WireValue,
) -> WireValue {
    let mut value = old_encode(spec.clone()).unwrap();
    let WireValue::Record { fields, .. } = &mut value else {
        panic!("record")
    };
    fields.insert("input".into(), input);
    fields.insert("output".into(), output);
    value
}

fn contract<T: ComponentValue>(method: String) -> Contract {
    let mut types = BTreeMap::new();
    let argument = T::shape(&mut types);
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "tool_spec".into(),
            major: 2,
        },
        types,
        methods: BTreeMap::from([(
            method,
            Method {
                arguments: vec![argument],
                output: Shape::Null,
            },
        )]),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn typed_wire_shape_and_roundtrip_match(spec in specs()) {
        let old = old_encode(spec.clone()).unwrap();
        let new = spec.clone().into_value().unwrap();
        prop_assert!(same_wire(&old, &new));
        let mut old_types = BTreeMap::new();
        let mut new_types = BTreeMap::new();
        prop_assert_eq!(ToolSpec::shape(&mut new_types), WireSpec::shape(&mut old_types));
        prop_assert_eq!(new_types, old_types);
        let oracle = old_decode(old).unwrap();
        prop_assert_eq!(ToolSpec::from_value(new).unwrap(), oracle);
    }

    #[test]
    fn malformed_trees_preserve_cross_field_error_order(
        spec in specs(), bytes in prop::collection::vec(any::<u8>(), 0..32),
        tag in "[a-z]{1,16}", depth in 65usize..70, reverse in any::<bool>(),
    ) {
        let bytes = WireValue::Bytes(bytes);
        let record = WireValue::Record { type_name: tag.clone(), fields: Default::default() };
        let variant = WireValue::Variant {
            type_name: tag.clone(), case: tag.clone(), value: Box::new(bytes.clone()),
        };
        let deep = (0..depth).fold(WireValue::String(tag.clone()), |v, _| WireValue::List(vec![v]));
        // 先完成两字段Data解码，再进入JSON转换，字节错误最后出现。
        for (output, message) in [
            (record.clone(), "Data without capabilities or nominal values"),
            (variant.clone(), "Data without capabilities or nominal values"),
            (WireValue::Float(f64::NAN), "finite Data float"),
            (WireValue::Float(f64::INFINITY), "finite Data float"),
            (WireValue::Float(f64::NEG_INFINITY), "finite Data float"),
            (deep.clone(), "Data nesting <= 64"),
            (bytes.clone(), "JSON has no bytes type"),
        ] {
            let value = replace_schemas(&spec, bytes.clone(), output);
            assert!(matches!(old_decode(value.clone()), Err(Error::ValueType(m)) if m == message));
            compare_decode(value);
        }
        let mut mixed = vec![bytes.clone(), record, variant, WireValue::Float(f64::NAN), deep];
        if reverse { mixed.reverse(); }
        let map = WireValue::Map([(tag, WireValue::List(mixed))].into_iter().collect());
        compare_decode(replace_schemas(&spec, bytes.clone(), map.clone()));
        compare_decode(replace_schemas(&spec, map, bytes));
    }

    #[test]
    fn complete_contract_fingerprint_is_unchanged(spec in specs()) {
        let method = format!("register_{}", spec.generation);
        let old = contract::<WireSpec>(method.clone());
        let new = contract::<ToolSpec>(method.clone());
        old.validate().unwrap();
        new.validate().unwrap();
        prop_assert_eq!(&new, &old);
        prop_assert_eq!(new.fingerprint().unwrap(), old.fingerprint().unwrap());
        old.check_arguments(&method, &[old_encode(spec.clone()).unwrap()]).unwrap();
        new.check_arguments(&method, &[spec.into_value().unwrap()]).unwrap();
    }

    #[test]
    fn extra_fields_and_wrong_identity_follow_legacy(spec in specs(), suffix in "[a-z]{1,16}") {
        let mut extra = old_encode(spec.clone()).unwrap();
        let WireValue::Record { fields, .. } = &mut extra else { panic!("record") };
        fields.insert(format!("extra_{suffix}"), WireValue::String(suffix.clone()));
        compare_decode(extra);
        let mut wrong = old_encode(spec).unwrap();
        let WireValue::Record { type_name, .. } = &mut wrong else { panic!("record") };
        *type_name = format!("wrong.{suffix}/v3");
        compare_decode(wrong);
    }
}
