//! 配置纯值编码的往返、歧义、能力与预算边界回归（2026）
use composition_compat::{
    ComponentValue, Contract, Effect, Interfaces, Loader, LocalExecutor,
    Object, Shape, Value, assembly::input_json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Serialize, Deserialize)]
struct Input {
    #[serde(with = "input_json")]
    value: Value,
}

#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.input.mode", version = 1)]
enum Mode {
    Idle,
    Active { signed: i64, unsigned: u64 },
}

#[derive(ComponentValue, Debug, PartialEq)]
#[component_value(name = "test.input", version = 1)]
struct Inputs {
    mode: Mode,
    count: i64,
}

fn round_trip(value: Value) -> Value {
    let encoded = serde_json::to_string(&Input { value }).unwrap();
    serde_json::from_str::<Input>(&encoded).unwrap().value
}

fn tagged(value: Json) -> Json {
    json!({"value": {"$composition_input": {
        "version": 1,
        "value": value
    }}})
}

#[test]
fn macro_record_and_variant_round_trip_preserves_nominal_identity() {
    let input = Inputs {
        mode: Mode::Active {
            signed: 7,
            unsigned: u64::MAX,
        },
        count: 42,
    };
    let restored = round_trip(input.into_value().unwrap());
    assert!(matches!(&restored, Value::Record { .. }));
    assert_eq!(
        Inputs::from_value(restored).unwrap(),
        Inputs {
            mode: Mode::Active {
                signed: 7,
                unsigned: u64::MAX
            },
            count: 42,
        }
    );
    assert_eq!(
        Mode::from_value(round_trip(Mode::Idle.into_value().unwrap())).unwrap(),
        Mode::Idle
    );
}

#[test]
fn bytes_integers_and_map_keep_all_value_branches() {
    let input = Value::Map(
        [
            ("signed".into(), Value::Integer(i64::MAX)),
            ("negative".into(), Value::Integer(i64::MIN)),
            ("unsigned".into(), Value::Unsigned(u64::MAX)),
            ("bytes".into(), Value::Bytes(vec![0, 128, 255])),
            (
                "list".into(),
                Value::List(vec![
                    Value::Null,
                    Value::Bool(true),
                    Value::String("中文".into()),
                    Value::Float(-0.0),
                ]),
            ),
        ]
        .into(),
    );
    let Value::Map(fields) = round_trip(input) else {
        panic!("Map")
    };
    assert!(matches!(fields["signed"], Value::Integer(i64::MAX)));
    assert!(matches!(fields["negative"], Value::Integer(i64::MIN)));
    assert!(matches!(fields["unsigned"], Value::Unsigned(u64::MAX)));
    assert!(matches!(&fields["bytes"], Value::Bytes(v) if v == &[0, 128, 255]));
    let Value::List(v) = &fields["list"] else {
        panic!("List")
    };
    assert!(matches!(v[0], Value::Null));
    assert!(matches!(v[1], Value::Bool(true)));
    assert!(matches!(&v[2], Value::String(v) if v == "中文"));
    assert!(matches!(v[3], Value::Float(v) if v.is_sign_negative()));
}

#[test]
fn ordinary_json_is_data_and_reserved_key_is_unambiguous() {
    let parsed: Input = serde_json::from_value(json!({"value": {
        "kind": "Record", "value": {"type_name": "fake"}, "n": 7
    }}))
    .unwrap();
    let Value::Map(fields) = parsed.value else {
        panic!("Map")
    };
    assert!(matches!(fields["n"], Value::Unsigned(7)));
    let value = Value::Map(
        [("$composition_input".into(), Value::String("literal".into()))].into(),
    );
    let Value::Map(fields) = round_trip(value) else {
        panic!("Map")
    };
    assert!(matches!(&fields["$composition_input"], Value::String(v)
        if v == "literal"));
    assert!(
        serde_json::from_value::<Input>(json!({"value": {
            "$composition_input": "literal"
        }}))
        .is_err()
    );
}

#[test]
fn strict_fields_versions_tags_and_numeric_bounds() {
    for invalid in [
        json!({"kind": "Integer", "value": 1, "extra": null}),
        json!({"kind": "Integer", "value": u64::MAX}),
        json!({"kind": "Integer", "value": 1.5}),
        json!({"kind": "Unsigned", "value": -1}),
        json!({"kind": "Unsigned", "value": 1.0}),
        json!({"kind": "Bytes", "value": [256]}),
        json!({"kind": "Bytes", "value": [-1]}),
        json!({"kind": "Null", "value": 1}),
        json!({"kind": "Record", "value": {
            "type_name": "test", "fields": {}, "extra": 0
        }}),
        json!({"kind": "Variant", "value": {
            "type_name": "test", "case": "Idle"
        }}),
    ] {
        assert!(
            serde_json::from_value::<Input>(tagged(invalid.clone())).is_err(),
            "{invalid}"
        );
    }
    for body in [
        json!({"version": 2, "value": {"kind": "Null"}}),
        json!({"value": {"kind": "Null"}}),
        json!({"version": 1, "value": {"kind": "Null"}, "extra": 0}),
    ] {
        assert!(
            serde_json::from_value::<Input>(json!({"value": {
                "$composition_input": body
            }}))
            .is_err()
        );
    }
    assert!(
        serde_json::from_value::<Input>(json!({"value": {
            "$composition_input": {"version": 1, "value": {"kind": "Null"}},
            "extra": 0
        }}))
        .is_err()
    );
}

#[test]
fn duplicate_fields_never_get_silently_overwritten() {
    for raw in [
        r#"{"value":{"n":1,"n":2}}"#,
        concat!(
            r#"{"value":{"$composition_input":{"version":1,"version":1,"#,
            r#""value":{"kind":"Null"}}}}"#,
        ),
        concat!(
            r#"{"value":{"$composition_input":{"version":1,"value":{"#,
            r#""kind":"Map","value":{"x":{"kind":"Null"},"#,
            r#""x":{"kind":"Null"}}}}}}"#,
        ),
    ] {
        let error = serde_json::from_str::<Input>(raw).err().unwrap();
        assert!(error.to_string().contains("duplicate input field"));
    }
}

#[test]
fn forged_capability_tags_are_rejected_at_any_depth() {
    for kind in ["Object", "Handle", "Transport", "Host", "Guest"] {
        let forged = json!({"kind": kind, "value": {"id": 1}});
        for payload in [
            forged.clone(),
            json!({"kind": "List", "value": [forged.clone()]}),
            json!({"kind": "Record", "value": {
                "type_name": "fake", "fields": {"cap": forged.clone()}
            }}),
        ] {
            assert!(serde_json::from_value::<Input>(tagged(payload)).is_err());
        }
    }
}

#[test]
fn restored_inputs_still_obey_nominal_fields_and_numeric_schema() {
    let mut types = BTreeMap::new();
    let shape = Inputs::shape(&mut types);
    let mut contract = Contract {
        interface: composition_compat::InterfaceId {
            namespace: "test".into(),
            name: "config".into(),
            major: 1,
        },
        types,
        methods: BTreeMap::from([(
            "inputs".into(),
            composition_compat::Method {
                arguments: vec![shape],
                output: Shape::Null,
            },
        )]),
    };
    let good = Inputs {
        mode: Mode::Idle,
        count: 7,
    }
    .into_value()
    .unwrap();
    let restored = round_trip(good.clone());
    contract.check_arguments("inputs", &[restored]).unwrap();
    let Value::Record { type_name, fields } = good else {
        panic!("Record")
    };
    let mut extra = fields.clone();
    extra.insert("unknown".into(), Value::Null);
    let mut unsigned = fields.clone();
    unsigned.insert("count".into(), Value::Unsigned(7));
    for (name, fields) in [
        (type_name.clone(), extra),
        (type_name.clone(), unsigned),
        ("forged/v1".into(), fields),
    ] {
        let restored = round_trip(Value::Record {
            type_name: name,
            fields,
        });
        assert!(matches!(
            contract.check_arguments("inputs", &[restored]),
            Err(composition_compat::Error::InvalidValue { .. })
        ));
    }
    contract.methods.get_mut("inputs").unwrap().arguments =
        vec![Shape::Integer {
            signed: true,
            bits: 8,
        }];
    let restored = round_trip(Value::Integer(128));
    assert!(matches!(
        contract.check_arguments("inputs", &[restored]),
        Err(composition_compat::Error::InvalidValue { .. })
    ));
}

#[test]
fn depth_node_blob_and_nonfinite_budgets_apply_both_ways() {
    let mut depth = Value::Null;
    for _ in 0..32 {
        depth = Value::List(vec![depth]);
    }
    round_trip(depth.clone());
    assert!(
        serde_json::to_value(Input {
            value: Value::List(vec![depth])
        })
        .is_err()
    );
    round_trip(Value::List(vec![Value::Null; 65_535]));
    assert!(
        serde_json::to_value(Input {
            value: Value::List(vec![Value::Null; 65_536])
        })
        .is_err()
    );
    round_trip(Value::Bytes(vec![0; 1_048_576]));
    for value in [
        Value::Bytes(vec![0; 1_048_577]),
        Value::String("a".repeat(1_048_577)),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
    ] {
        assert!(serde_json::to_value(Input { value }).is_err());
    }
    for raw in [
        json!({"value": vec![Json::Null; 65_536]}),
        json!({"value": "a".repeat(1_048_577)}),
        tagged(json!({"kind": "Bytes", "value": vec![0; 1_048_577]})),
    ] {
        assert!(serde_json::from_value::<Input>(raw).is_err());
    }
    let large = Value::List(vec![Value::String("a".repeat(1_048_576)); 17]);
    assert!(serde_json::to_value(Input { value: large }).is_err());
    let mut deep = json!({"kind": "Null"});
    for _ in 0..33 {
        deep = json!({"kind": "List", "value": [deep]});
    }
    assert!(serde_json::from_value::<Input>(tagged(deep)).is_err());
    let cumulative = json!({"value": vec!["a".repeat(1_048_576); 17]});
    assert!(serde_json::from_value::<Input>(cumulative).is_err());
    assert!(serde_json::from_str::<Input>(r#"{"value":1e400}"#).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn real_handle_object_and_transport_cannot_be_serialized() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = composition_core::Runtime::new_local();
            let loader = Loader::new(executor.clone(), Interfaces::default());
            let saved = Rc::new(RefCell::new(None));
            let slot = saved.clone();
            let component = loader
                .native(
                    composition_compat::Definition {
                        name: "input-capability".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![],
                    },
                    move |context, _| {
                        *slot.borrow_mut() = Some(context);
                        Box::pin(async { Ok(Effect::read(Value::Null)) })
                    },
                )
                .unwrap();
            runtime
                .insert(component, composition_core::View::default())
                .await
                .unwrap();
            runtime.settle().await.unwrap();
            let context = saved.borrow().clone().unwrap();
            let endpoint = executor
                .endpoint(|_, _| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                })
                .unwrap();
            let object = Object::export(
                &executor,
                context,
                Contract {
                    interface: composition_compat::InterfaceId {
                        namespace: "test".into(),
                        name: "input".into(),
                        major: 1,
                    },
                    types: BTreeMap::new(),
                    methods: BTreeMap::from([(
                        "read".into(),
                        composition_compat::Method {
                            arguments: vec![],
                            output: Shape::Null,
                        },
                    )]),
                },
                |_, _, _| Box::pin(async { Ok(Effect::read(Value::Null)) }),
            )
            .unwrap();
            let transport =
                composition_compat::portable::TransportCapability::new(
                    1, 1, false, None,
                );
            for value in [
                Value::Handle(endpoint),
                Value::Object(object),
                Value::Transport(transport),
            ] {
                assert!(
                    serde_json::to_value(Input {
                        value: Value::List(vec![value])
                    })
                    .is_err()
                );
            }
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
