//! 可选声明的结构值、去重优先级与严格指纹属性。
use composition_compat::{
    ComponentValue, Contract, Error, InterfaceId, Method, Presence,
    Requirement, Shape, Value, assembly::AssemblyDefinition,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

fn contract(name: String, output: Shape) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name,
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "read".into(),
            Method {
                arguments: vec![],
                output,
            },
        )]),
    }
}
fn definition(requires: Vec<Requirement<Contract>>) -> AssemblyDefinition {
    AssemblyDefinition {
        name: "requirements".into(),
        factory: composition_compat::assembly::AssemblyFactory {
            backend: "test".into(),
            version: 1,
            source: String::new(),
            backend_options: composition_compat::Data::Map(BTreeMap::new()),
            limits: Default::default(),
        },
        input: Shape::Null,
        types: BTreeMap::new(),
        requires,
        provides: vec![],
        children: vec![],
    }
}
proptest! {
    #[test]
    fn name_requirements_roundtrip(
        name in "[a-z]{1,24}", optional in any::<bool>(),
    ) {
        let requirement = if optional {
            Requirement::optional(name)
        } else {
            Requirement::required(name)
        };
        let restored = Requirement::<String>::from_value(
            requirement.clone().into_value().unwrap(),
        ).unwrap();
        prop_assert_eq!(requirement, restored);
    }

    #[test]
    fn required_wins_in_either_order(
        name in "[a-z]{1,24}", reverse in any::<bool>(),
    ) {
        let target = contract(name, Shape::String);
        let mut requires = vec![
            Requirement::required(target.clone()),
            Requirement::optional(target),
        ];
        if reverse { requires.reverse(); }
        let definition = definition(requires);
        definition.validate(&Value::Null).unwrap();
        let merged = definition.requirements().unwrap();
        prop_assert_eq!(merged.len(), 1);
        prop_assert_eq!(merged[0].presence, Presence::Required);
    }

    #[test]
    fn optional_duplicate_retains_fingerprint_checks(name in "[a-z]{1,24}") {
        let first = contract(name.clone(), Shape::String);
        let second = contract(name, Shape::Bool);
        let definition = definition(vec![
            Requirement::optional(first),
            Requirement::optional(second),
        ]);
        prop_assert!(matches!(
            definition.validate(&Value::Null),
            Err(Error::ContractMismatch(_))
        ));
    }

    #[test]
    fn contract_requirements_roundtrip(name in "[a-z]{1,24}") {
        let requirement = Requirement::optional(contract(name, Shape::Null));
        let expected = requirement.target.fingerprint().unwrap();
        let restored = Requirement::<Contract>::from_value(
            requirement.into_value().unwrap(),
        ).unwrap();
        prop_assert_eq!(restored.presence, Presence::Optional);
        prop_assert_eq!(restored.target.fingerprint().unwrap(), expected);
    }

    #[test]
    fn merging_preserves_first_declaration_slots(
        names in prop::collection::vec("[a-z]{1,12}", 1..24),
    ) {
        let mut expected = Vec::new();
        let mut requires = Vec::new();
        for name in names {
            if !expected.contains(&name) { expected.push(name.clone()); }
            requires.push(Requirement::optional(contract(name, Shape::Null)));
        }
        let merged = definition(requires).requirements().unwrap();
        let actual: Vec<_> = merged.into_iter()
            .map(|item| item.target.interface.name).collect();
        prop_assert_eq!(actual, expected);
    }
}
