//! 装配输入验证和结构化传输不依赖解释器或JSON
use composition_compat::{
    ComponentValue, Data, Error, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory, AssemblyInstance},
    language,
};
use std::collections::BTreeMap;

fn definition() -> AssemblyDefinition {
    AssemblyDefinition {
        name: "typed-input".into(),
        factory: AssemblyFactory {
            backend: "test-runtime".into(),
            version: 2,
            source: "not executed by validation".into(),
            backend_options: Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        },
        input: Shape::Record(BTreeMap::from([(
            "prefix".into(),
            Shape::String,
        )])),
        types: BTreeMap::new(),
        requires: vec![],
        provides: vec![],
        children: vec![],
    }
}

fn inputs() -> Value {
    Value::Map(
        [("prefix".into(), Value::String("instance-only".into()))].into(),
    )
}

#[test]
fn assembly_round_trip_preserves_inputs_and_separates_backend_options() {
    let mut definition = definition();
    definition.children.push(AssemblyInstance {
        definition: Box::new(definition.clone()),
        inputs: inputs(),
    });
    let encoded = definition.into_value().unwrap();
    assert!(matches!(&encoded, Value::Record { .. }));
    let decoded = AssemblyDefinition::from_value(encoded).unwrap();
    decoded.validate(&inputs()).unwrap();
    assert_eq!(decoded.children.len(), 1);
    assert!(
        matches!(&decoded.factory.backend_options, Data::Map(values) if values.is_empty())
    );
}

#[test]
fn input_shape_rejects_missing_extra_wrong_type_and_unknown_type_reference() {
    let definition = definition();
    for value in [
        Value::Null,
        Value::Map(Default::default()),
        Value::Map([("prefix".into(), Value::Bool(true))].into()),
        Value::Map(
            [
                ("prefix".into(), Value::String("value".into())),
                ("extra".into(), Value::Null),
            ]
            .into(),
        ),
    ] {
        assert!(matches!(
            definition.validate(&value),
            Err(Error::InvalidValue { .. })
        ));
    }
    let mut definition = definition;
    definition.input = Shape::Ref("missing".into());
    assert!(matches!(
        definition.validate(&inputs()),
        Err(Error::InvalidContract(_))
    ));
}

#[test]
fn assembly_depth_is_bounded_before_backend_preparation() {
    let mut root = definition();
    for _ in 0..15 {
        let mut parent = definition();
        parent.children.push(AssemblyInstance {
            definition: Box::new(root),
            inputs: inputs(),
        });
        root = parent;
    }
    root.validate(&inputs()).unwrap();
    let mut parent = definition();
    parent.children.push(AssemblyInstance {
        definition: Box::new(root),
        inputs: inputs(),
    });
    assert!(matches!(
        parent.validate(&inputs()),
        Err(Error::InvalidDefinition(_))
    ));
}
