//! 装箱只改变 Rust 布局，字段名义身份及组件值形状保持原协议。
use composition_compat::{ComponentValue, Data, PortableValue};
use magumu_agent::execution::*;
use magumu_agent::facts::*;
use magumu_agent::interfaces::{NextTurn, PreparedTurn};
use proptest::prelude::*;
use std::collections::BTreeMap;

#[derive(ComponentValue, PortableValue)]
#[component_value(name = "agent.kernel.call_failure", version = 1)]
struct InlineFailure {
    invocation: Option<InvocationId>,
    kind: FailureKind,
    domain: String,
    code: String,
    message: String,
    payload: Data,
}
fn same_shape<A: ComponentValue, B: ComponentValue>() {
    let mut left = BTreeMap::new();
    let mut right = BTreeMap::new();
    assert_eq!(A::shape(&mut left), B::shape(&mut right));
    assert_eq!(left, right);
}
#[test]
fn boxed_fields_keep_nominal_wire_shapes_and_small_layouts() {
    same_shape::<InlineFailure, CallFailure>();
    same_shape::<ModelCompleted, Box<ModelCompleted>>();
    same_shape::<PreparedTurn, Box<PreparedTurn>>();
    assert!(std::mem::size_of::<CallFailure>() <= 128);
    assert!(std::mem::size_of::<FactBody>() <= 200);
    assert!(std::mem::size_of::<NextTurn>() <= 16);
}
proptest! {
    #[test]
    fn failure_payload_cross_decodes_with_inline_wire(
        domain in ".{0,32}", code in ".{0,32}", text in ".{0,64}",
        value in any::<u64>(),
    ) {
        let original = InlineFailure {
            invocation: Some(InvocationId(code.clone())),
            kind: FailureKind::Http { status: 503 }, domain, code,
            message: text, payload: Data::Unsigned(value),
        };
        let boxed = CallFailure::from_value(original.into_value().unwrap())
            .unwrap();
        prop_assert_eq!(boxed.payload.as_ref(), &Data::Unsigned(value));
        let inline = InlineFailure::from_value(boxed.into_value().unwrap())
            .unwrap();
        prop_assert_eq!(inline.payload, Data::Unsigned(value));
    }
}
