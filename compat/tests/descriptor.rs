//! 描述缓存只保存类型图；动态身份独立、错误字段地址及能力检查不放宽。
use composition_compat::{
    ComponentValue, ContractDescriptor, Error, ExportObject, Result, Shape,
    Value, component_interface,
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};

#[test]
fn registry_metadata_reuses_frozen_description_and_keeps_conflict_checks() {
    use composition_compat::{Contract, InterfaceId, Interfaces, Method};
    let interfaces = Interfaces::default();
    let mut contract = Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "frozen_registry".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "read".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    };
    let name = interfaces.declare_contract(contract.clone()).unwrap();
    let frozen = interfaces.describe_descriptor(&name).unwrap();
    for _ in 0..8 {
        let repeated = interfaces.describe_descriptor(&name).unwrap();
        assert!(std::ptr::eq(frozen.contract(), repeated.contract()));
        assert_eq!(frozen.fingerprint(), repeated.fingerprint());
    }
    contract.methods.get_mut("read").unwrap().output = Shape::Null;
    assert!(matches!(
        interfaces.declare_contract(contract),
        Err(Error::ContractMismatch(_))
    ));
    assert_eq!(
        interfaces.describe_descriptor(&name).unwrap().fingerprint(),
        frozen.fingerprint(),
    );
}
static SHAPES: AtomicUsize = AtomicUsize::new(0);
struct Counted(u64);
impl ComponentValue for Counted {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        SHAPES.fetch_add(1, Ordering::Relaxed);
        u64::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        self.0.into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        u64::from_value(value).map(Self)
    }
}
struct Service;
#[component_interface(
    namespace = "test",
    name = "cached_descriptor",
    version = 1
)]
impl Service {
    pub fn echo(&self, value: Counted) -> Result<Counted> {
        Ok(value)
    }
}
#[test]
fn fixed_and_dynamic_descriptions_do_not_rebuild_dto_shapes() {
    let fixed = Service::contract_descriptor().unwrap();
    let before = SHAPES.load(Ordering::Relaxed);
    assert_eq!(before, 2);
    let mut identity = Service::interface_id();
    identity.name = "dynamic_name".into();
    let dynamic = Service::contract_descriptor_at(identity.clone()).unwrap();
    assert_ne!(fixed.fingerprint(), dynamic.fingerprint());
    for _ in 0..10 {
        assert_eq!(
            Service::contract_descriptor().unwrap().fingerprint(),
            fixed.fingerprint()
        );
        assert_eq!(
            Service::contract_descriptor_at(identity.clone())
                .unwrap()
                .fingerprint(),
            dynamic.fingerprint()
        );
        assert_eq!(
            Service::contract().fingerprint().unwrap(),
            fixed.fingerprint()
        );
    }
    assert_eq!(SHAPES.load(Ordering::Relaxed), before);
    identity.major = 0;
    assert!(Service::contract_descriptor_at(identity).is_err());

    assert!(
        fixed
            .check_arguments("echo", &[Value::Unsigned(u64::MAX)])
            .is_ok()
    );
    assert!(matches!(fixed.check_arguments("echo", &[Value::Null]),
        Err(Error::InvalidValue { path, .. }) if path == "arguments[0]"));
    assert!(matches!(fixed.check_output("echo", &Value::Null),
        Err(Error::InvalidValue { path, .. }) if path == "output"));
    assert!(matches!(
        fixed.check_output("absent", &Value::Null),
        Err(Error::UnknownMethod(_))
    ));
}
#[test]
fn mutable_contract_cannot_change_a_prepared_descriptor() {
    let mut original = Service::contract();
    let descriptor = ContractDescriptor::new(original.clone()).unwrap();
    original.methods.get_mut("echo").unwrap().output = Shape::Null;
    assert!(original.check_output("echo", &Value::Null).is_ok());
    assert!(descriptor.check_output("echo", &Value::Null).is_err());
    original
        .types
        .insert("invalid".into(), Shape::Ref("missing".into()));
    assert!(ContractDescriptor::new(original).is_err());
}

#[test]
fn restricted_registry_preserves_frozen_graph_and_rejects_invalid_redeclarations()
 {
    let interfaces = composition_compat::Interfaces::default();
    let original = Service::contract();
    let name = interfaces.declare_contract(original.clone()).unwrap();
    let restricted =
        interfaces.restricted(std::slice::from_ref(&name)).unwrap();

    // 公开描述是独立可变副本；修改它不能污染已冻结目录。
    let mut changed = restricted.describe(&name).unwrap();
    changed.methods.get_mut("echo").unwrap().output = Shape::Null;
    assert!(matches!(
        interfaces.declare_contract(changed.clone()),
        Err(Error::ContractMismatch(_))
    ));
    changed
        .types
        .insert("broken".into(), Shape::Ref("absent".into()));
    assert!(matches!(
        interfaces.declare_contract(changed),
        Err(Error::InvalidContract(_))
    ));
    assert_eq!(interfaces.describe(&name).unwrap(), original);
    assert_eq!(restricted.describe(&name).unwrap(), original);

    // 受限目录拥有描述，不依赖原目录或缓存中的弱引用维持有效性。
    drop(interfaces);
    assert_eq!(restricted.describe(&name).unwrap(), original);
    assert_eq!(restricted.declare_contract(original).unwrap(), name);
}
