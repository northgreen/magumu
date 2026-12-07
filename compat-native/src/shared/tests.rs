//! 中立能力只在原实例中使用；已知对象Shape不退化为Dynamic
use super::*;
use composition_compat::{
    ExportObject, Shape,
    portable::{ServiceRef, factory::ComponentFactory},
};

#[test]
fn transport_checks_instance_and_preserves_known_object_contract() {
    let contract = ComponentFactory::contract();
    let wire = Wire::Host(crate::Capability {
        id: 7,
        contract: Some(contract.clone()),
    });
    let value = codec::decode(wire, 41).unwrap();
    let object = ServiceObject::from_value(value.clone()).unwrap();
    assert_eq!(
        object.contract().fingerprint().unwrap(),
        contract.fingerprint().unwrap()
    );
    assert!(matches!(
        codec::encode(value.clone(), 42),
        Err(Error::InvalidOperation(_))
    ));
    assert!(
        matches!(codec::encode(value, 41), Ok(Wire::Host(cap)) if cap.id == 7)
    );
    let shape = <ServiceRef<ComponentFactory> as ComponentValue>::shape(
        &mut std::collections::BTreeMap::new(),
    );
    assert_eq!(shape, Shape::Object(contract.interface));
}
#[test]
fn nested_callbacks_keep_their_direction_without_data_encoding_fallback() {
    let wire = Wire::List(vec![Wire::Guest(crate::Capability {
        id: 9,
        contract: None,
    })]);
    let value = codec::decode(wire, 1).unwrap();
    let Wire::List(values) = codec::encode(value, 1).unwrap() else {
        panic!("list")
    };
    let Wire::Guest(cap) = &values[0] else {
        panic!("guest capability")
    };
    assert_eq!(cap.id, 9);
    assert!(cap.contract.is_none());
}
