use super::*;

#[test]
fn preconverted_definitions_keep_length_name_and_generation_inputs() {
    let spec = ToolSpec {
        default_policy: None,
        name: "fixture".into(),
        description: "fixture schema".into(),
        input: serde_json::json!({"type": "object"}),
        output: serde_json::Value::Null,
        generation: 17,
        permission: crate::Permission::Read,
        parallel: false,
    };
    let definition = convert::definition(&spec).unwrap();
    assert!(
        validate_definitions(
            std::slice::from_ref(&spec),
            std::slice::from_ref(&definition)
        )
        .is_ok()
    );
    assert!(matches!(
        validate_definitions(std::slice::from_ref(&spec), &[]),
        Err(Error::Protocol(_))
    ));
    let mut changed = definition;
    changed.name.push_str("-changed");
    assert!(matches!(
        validate_definitions(std::slice::from_ref(&spec), &[changed]),
        Err(Error::Protocol(_))
    ));
    assert_eq!(spec.generation, 17);
    assert!(!spec.parallel);
}
