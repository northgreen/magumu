//! 成功路径延迟格式化不能改变错误地址、字段集合或动态深度语义
use composition_compat::{Contract, Error, InterfaceId, Method, Shape, Value};
use std::collections::BTreeMap;

fn contract(shape: Shape) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "paths".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "check".into(),
            Method {
                arguments: vec![shape.clone()],
                output: shape,
            },
        )]),
    }
}

#[test]
fn nested_field_index_and_map_errors_keep_exact_paths() {
    let schema = contract(Shape::List(Box::new(Shape::Map(Box::new(
        Shape::Record(BTreeMap::from([("field".into(), Shape::Bool)])),
    )))));
    let value =
        Value::List(vec![Value::Map(composition_compat::ValueMap::from([(
            "key.with.dot".into(),
            Value::Map(composition_compat::ValueMap::from([(
                "field".into(),
                Value::Null,
            )])),
        )]))]);
    assert!(matches!(
        schema.check_output("check", &value),
        Err(Error::InvalidValue { path, expected })
            if path == "output[0].key.with.dot.field" && expected == "Bool"
    ));
    assert!(matches!(
        schema.check_arguments("check", &[value]),
        Err(Error::InvalidValue { path, expected })
            if path == "arguments[0][0].key.with.dot.field" && expected == "Bool"
    ));
}

#[test]
fn field_set_and_dynamic_depth_errors_keep_exact_paths() {
    let schema = contract(Shape::Record(BTreeMap::from([(
        "field".into(),
        Shape::Bool,
    )])));
    assert!(matches!(
        schema.check_output("check", &Value::Map(composition_compat::ValueMap::new())),
        Err(Error::InvalidValue { path, expected })
            if path == "output" && expected == "精确匹配字段集合"
    ));
    let schema = contract(Shape::Dynamic);
    let mut value = Value::Null;
    for _ in 0..65 {
        value = Value::List(vec![value]);
    }
    assert!(matches!(
        schema.check_output("check", &value),
        Err(Error::InvalidValue { path, expected })
            if path == "output" && expected == "动态值深度不超过64"
    ));
}
