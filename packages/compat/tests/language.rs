//! 语言v2固定DTO、严格选项与能力边界；不通过JSON构造协议载荷
use composition_compat::{
    ComponentValue, Data, Error, Shape, Value,
    language::{self, Capability, Description, Limits, OptionsSchema, Prepare},
};
use std::collections::BTreeMap;

fn request() -> Prepare {
    Prepare {
        name: "module.lua".into(),
        source: "return function()end".into(),
        options: Data::Map(BTreeMap::new()),
        limits: Limits::tool(),
    }
}
fn description() -> Description {
    Description {
        name: "lua".into(),
        limits: Limits::tool().required(),
        options: OptionsSchema::Record(BTreeMap::new()),
    }
}
#[test]
fn fixed_payloads_have_stable_v2_nominal_identity() {
    let value = request().into_value().unwrap();
    let Value::Record { ref type_name, .. } = value else {
        panic!("record")
    };
    assert_eq!(type_name, "composition.language.prepare/v2");
    let decoded = Prepare::from_value(value).unwrap();
    description().check(&decoded).unwrap();
    let backend = language::contract("lua", 2);
    let factory = language::factory_contract();
    backend.validate().unwrap();
    factory.validate().unwrap();
    assert_eq!(backend.interface.major, 2);
    assert_eq!(factory.interface.major, 2);
    assert!(matches!(backend.methods["describe"].output, Shape::Ref(_)));
}
#[test]
fn options_preserve_exact_integers_bytes_and_null_without_text() {
    let mut description = description();
    description.options = OptionsSchema::Record(BTreeMap::from([
        (
            "count".into(),
            OptionsSchema::Integer {
                signed: false,
                bits: 64,
            },
        ),
        ("bytes".into(), OptionsSchema::Bytes),
        ("empty".into(), OptionsSchema::Null),
    ]));
    let mut request = request();
    request.options = Data::Map(BTreeMap::from([
        ("count".into(), Data::Unsigned(u64::MAX)),
        ("bytes".into(), Data::Bytes(vec![0, 255])),
        ("empty".into(), Data::Null),
    ]));
    let expected = request.options.clone();
    let decoded = Prepare::from_value(request.into_value().unwrap()).unwrap();
    assert_eq!(decoded.options, expected);
    description.check(&decoded).unwrap();
}
#[test]
fn unknown_fields_capabilities_and_invalid_budgets_are_rejected() {
    let mut request = request();
    request.options =
        Data::Map(BTreeMap::from([("unknown".into(), Data::Bool(true))]));
    assert!(description().check(&request).is_err());
    request.options = Data::Map(BTreeMap::new());
    let mut limited = description();
    limited.limits.remove(&Capability::Instructions);
    assert!(matches!(
        limited.check(&request),
        Err(Error::InvalidDefinition(_))
    ));
    request.limits.instructions = Some(0);
    assert!(matches!(
        request.validate(),
        Err(Error::InvalidDefinition(_))
    ));
    let Value::Variant { type_name, .. } =
        Capability::Memory.into_value().unwrap()
    else {
        panic!("variant")
    };
    assert!(
        Capability::from_value(Value::Variant {
            type_name,
            case: "unknown".into(),
            value: Box::new(Value::Null),
        })
        .is_err()
    );
}
#[test]
fn nominal_payload_cannot_hide_capabilities_in_options() {
    let Value::Record {
        type_name,
        mut fields,
    } = request().into_value().unwrap()
    else {
        panic!("record")
    };
    // 即使Dynamic Shape允许名义值，Prepare的Data解码仍必须拒绝
    fields.insert("options".into(), Limits::tool().into_value().unwrap());
    assert!(Prepare::from_value(Value::Record { type_name, fields }).is_err());
}
#[test]
fn fixed_payload_rejects_unknown_and_missing_fields() {
    let Value::Record {
        type_name,
        mut fields,
    } = request().into_value().unwrap()
    else {
        panic!("record")
    };
    fields.insert("extra".into(), Value::Null);
    assert!(
        Prepare::from_value(Value::Record {
            type_name: type_name.clone(),
            fields: fields.clone(),
        })
        .is_err()
    );
    fields.remove("extra");
    fields.remove("limits");
    assert!(Prepare::from_value(Value::Record { type_name, fields }).is_err());
}

#[test]
fn invalid_or_excessively_nested_option_schemas_are_rejected() {
    let mut description = description();
    description.options = OptionsSchema::Integer {
        signed: false,
        bits: 0,
    };
    assert!(description.validate().is_err());
    description.options = OptionsSchema::Null;
    for _ in 0..66 {
        description.options =
            OptionsSchema::List(Box::new(description.options));
    }
    assert!(matches!(
        description.validate(),
        Err(Error::InvalidDefinition(_))
    ));
}

#[test]
fn external_limits_configuration_remains_strict() {
    assert!(
        serde_json::from_str::<Limits>(r#"{"no_stdout":true}"#)
            .unwrap()
            .no_stdout
    );
    assert!(serde_json::from_str::<Limits>(r#"{"unknown":true}"#).is_err());
    assert!(serde_json::from_str::<Limits>(r#"{"instructions":-1}"#).is_err());
}
