//! 拥有型文本的 Rust 存储布局与组件文本协议分别验证。
use composition_compat::{ComponentValue, PortableValue};
use proptest::prelude::*;
use std::collections::BTreeMap;

proptest! {
    #[test]
    fn boxed_text_is_wire_equivalent_to_string(
        characters in prop::collection::vec(any::<char>(), 0..256),
    ) {
        fn portable<T: PortableValue>() {}
        portable::<Box<str>>();
        let text: String = characters.into_iter().collect();
        let boxed: Box<str> = text.clone().into_boxed_str();
        let wire = boxed.into_value().unwrap();
        prop_assert_eq!(String::from_value(wire).unwrap(), text.clone());
        let wire = text.clone().into_value().unwrap();
        let decoded = Box::<str>::from_value(wire).unwrap();
        prop_assert_eq!(decoded.as_ref(), text.as_str());
        let mut boxed_types = BTreeMap::new();
        let mut string_types = BTreeMap::new();
        prop_assert_eq!(
            Box::<str>::shape(&mut boxed_types),
            String::shape(&mut string_types),
        );
        prop_assert_eq!(boxed_types, string_types);
    }
}
