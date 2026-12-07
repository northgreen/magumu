//! 展示快照的纯数据边界、名义形状和 JSON 字段回归。
use super::{DisplayFailure, ExecutionView};
use composition_compat::{ComponentValue, Data, Error, PortableValue, Shape};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn bounded_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("有限 JSON 浮点", |value| value.is_finite())
            .prop_map(Value::from),
        ".{0,32}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map(".{0,16}", inner, 0..8)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

fn execution(arguments: Value) -> ExecutionView {
    ExecutionView {
        tool_session: Some("工具宿主".into()),
        tool_generation: u64::MAX,
        approval: None,
        id: "调用\0标识".into(),
        run: u64::MAX,
        agent: 9,
        name: "fs.read".into(),
        arguments,
        state: "finished".into(),
        output: None,
        error: Some(DisplayFailure {
            kind: "test.failure".into(),
            message: "展示错误".into(),
        }),
        progress: "已完成".into(),
        started_ms: 1,
        finished_ms: Some(u64::MAX),
    }
}

proptest! {
    #[test]
    fn bounded_json_and_nested_options_round_trip(
        arguments in bounded_json(),
        approval in prop::option::of(bounded_json()),
        output in prop::option::of(bounded_json()),
        tool_session in prop::option::of(".{0,32}"),
        finished_ms in prop::option::of(any::<u64>()),
        has_error in any::<bool>(),
    ) {
        let mut source = execution(arguments);
        source.approval = approval;
        source.output = output;
        source.tool_session = tool_session;
        source.finished_ms = finished_ms;
        source.error = source.error.filter(|_| has_error);
        let serialized = serde_json::to_value(&source).unwrap();
        let restored = ExecutionView::from_value(
            source.clone().into_value().unwrap(),
        ).unwrap();
        prop_assert_eq!(&restored, &source);
        prop_assert_eq!(serde_json::to_value(restored).unwrap(), serialized);

        for nested in [None, Some(None), Some(Some(source))] {
            let restored = Option::<Option<ExecutionView>>::from_value(
                nested.clone().into_value().unwrap(),
            ).unwrap();
            prop_assert_eq!(restored, nested);
        }
    }
}

#[test]
fn execution_shape_keeps_nominal_identity_and_all_fields() {
    fn portable<T: PortableValue>() {}
    portable::<ExecutionView>();
    let mut types = BTreeMap::new();
    assert_eq!(
        ExecutionView::shape(&mut types),
        Shape::Ref("ui.execution_view/v1".into()),
    );
    let expected = BTreeMap::from([
        ("tool_session".into(), Option::<String>::shape(&mut types)),
        ("tool_generation".into(), u64::shape(&mut types)),
        ("approval".into(), Option::<Data>::shape(&mut types)),
        ("id".into(), String::shape(&mut types)),
        ("run".into(), u64::shape(&mut types)),
        ("agent".into(), u64::shape(&mut types)),
        ("name".into(), String::shape(&mut types)),
        ("arguments".into(), Shape::Dynamic),
        ("state".into(), String::shape(&mut types)),
        ("output".into(), Option::<Data>::shape(&mut types)),
        ("error".into(), Option::<DisplayFailure>::shape(&mut types)),
        ("progress".into(), String::shape(&mut types)),
        ("started_ms".into(), u64::shape(&mut types)),
        ("finished_ms".into(), Option::<u64>::shape(&mut types)),
    ]);
    assert_eq!(
        types.get("ui.execution_view/v1"),
        Some(&Shape::Record(expected)),
    );
    assert_eq!(
        types.get("ui.display_failure/v1"),
        Some(&Shape::Record(BTreeMap::from([
            ("kind".into(), Shape::String),
            ("message".into(), Shape::String),
        ]))),
    );
}

#[test]
fn optional_json_null_and_absence_remain_distinct() {
    for approval in [None, Some(Value::Null)] {
        for output in [None, Some(Value::Null)] {
            let mut source = execution(json!({
                "integer": i64::MIN,
                "unsigned": u64::MAX,
                "float": -0.0,
                "nested": [{"type_name": "ui.display_failure/v1"}],
            }));
            source.approval = approval.clone();
            source.output = output;
            let restored =
                ExecutionView::from_value(source.clone().into_value().unwrap())
                    .unwrap();
            assert_eq!(restored, source);
        }
    }
}

#[test]
fn wire_uses_data_trees_and_rejects_non_json_values() {
    use composition_compat::Value as WireValue;

    let WireValue::Record {
        type_name,
        mut fields,
    } = execution(json!({"text": [null, true, 42]}))
        .into_value()
        .unwrap()
    else {
        panic!("展示快照必须为名义记录");
    };
    assert_eq!(type_name, "ui.execution_view/v1");
    assert!(matches!(fields.get("arguments"), Some(WireValue::Map(_))));
    for invalid in [
        WireValue::Bytes(vec![1, 2]),
        WireValue::Float(f64::INFINITY),
        DisplayFailure {
            kind: "test".into(),
            message: "禁止嵌入名义值".into(),
        }
        .into_value()
        .unwrap(),
    ] {
        *fields.get_mut("arguments").unwrap() = invalid;
        assert!(matches!(
            ExecutionView::from_value(WireValue::Record {
                type_name: type_name.clone(),
                fields: fields.clone(),
            }),
            Err(Error::ValueType(_)),
        ));
    }
}

#[test]
fn serde_keeps_json_fields_and_rejects_unknown_fields() {
    let mut source = execution(json!({"path": "文件.txt"}));
    source.approval = Some(json!({"source": "user"}));
    source.output = Some(json!({"images": [{"data": [0, 1, 255]}]}));
    let serialized = serde_json::to_value(&source).unwrap();
    assert_eq!(serialized.as_object().unwrap().len(), 14);
    assert_eq!(serialized["arguments"], source.arguments);
    assert_eq!(serialized["approval"], source.approval.clone().unwrap());
    assert_eq!(serialized["output"], source.output.clone().unwrap());
    assert_eq!(
        serde_json::from_value::<ExecutionView>(serialized.clone()).unwrap(),
        source,
    );
    let mut unknown = serialized;
    unknown["unknown"] = Value::Null;
    assert!(serde_json::from_value::<ExecutionView>(unknown).is_err());
}

#[test]
fn execution_rejects_wrong_nominal_identity_and_excessive_json_depth() {
    use composition_compat::Value as WireValue;

    let WireValue::Record { fields, .. } =
        execution(Value::Null).into_value().unwrap()
    else {
        panic!("展示快照必须为名义记录");
    };
    assert!(matches!(
        ExecutionView::from_value(WireValue::Record {
            type_name: "ui.execution_view/v2".into(),
            fields,
        }),
        Err(Error::ValueType(_)),
    ));
    let mut nested = Value::Null;
    for _ in 0..65 {
        nested = Value::Array(vec![nested]);
    }
    for field in ["arguments", "approval", "output"] {
        let mut source = execution(Value::Null);
        match field {
            "arguments" => source.arguments = nested.clone(),
            "approval" => source.approval = Some(nested.clone()),
            "output" => source.output = Some(nested.clone()),
            _ => unreachable!(),
        }
        assert!(matches!(
            source.into_value(),
            Err(Error::ValueType("Data nesting <= 64")),
        ));
    }
}
