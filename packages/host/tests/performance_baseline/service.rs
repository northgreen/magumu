//! Typed DTO fixture exported only through the original application's core.

use super::{Result, require};
use composition_compat::{
    ComponentValue, Contract, Effect, Error, InterfaceId, Method, Object,
    Shape, Value,
};
use composition_host::{Application, PreparedAssembly};
use std::collections::BTreeMap;

pub(super) const SMALL_BYTES: usize = 32;
pub(super) const LARGE_BYTES: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "baseline.payload", version = 1)]
pub(super) struct Payload {
    sequence: u64,
    text: String,
    chunks: Vec<String>,
}

impl Payload {
    pub fn new(bytes: usize, sequence: usize) -> Self {
        Self {
            sequence: sequence as u64,
            text: "x".repeat(bytes),
            chunks: (0..4).map(|index| format!("chunk-{index:02}")).collect(),
        }
    }

    pub fn check(&self, value: Value) -> Result<()> {
        require(
            Self::from_value(value)? == *self,
            "managed DTO round trip changed payload fields",
        )
    }
}

pub(super) fn original_error() -> Error {
    Error::InvalidOperation("baseline original service error".into())
}

pub(super) fn contract(name: &str) -> Contract {
    let mut types = BTreeMap::new();
    let payload = Payload::shape(&mut types);
    let integer = u64::shape(&mut types);
    Contract {
        interface: InterfaceId {
            namespace: "baseline".into(),
            name: name.into(),
            major: 1,
        },
        types,
        methods: BTreeMap::from([
            (
                "echo".into(),
                Method {
                    arguments: vec![payload.clone()],
                    output: payload,
                },
            ),
            (
                "generation".into(),
                Method {
                    arguments: vec![],
                    output: integer,
                },
            ),
            (
                "fail".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
        ]),
    }
}

/// PreparedAssembly retains the actual factory and exports the strict contract.
pub(super) fn component(
    app: &Application,
    name: &str,
    generation: u64,
) -> Result<composition_core::Component> {
    let contract = contract(name);
    PreparedAssembly::new(vec![contract.clone()], vec![], move |owner, ex| {
        let contract = contract.clone();
        Box::pin(async move {
            let object = Object::export(
                &ex,
                owner,
                contract,
                move |_, method, arguments| {
                    Box::pin(
                        async move { dispatch(&method, arguments, generation) },
                    )
                },
            )?;
            Ok(vec![object])
        })
    })?
    .component(app.executor(), app.interfaces())
}

fn dispatch(
    method: &str,
    mut arguments: Vec<Value>,
    generation: u64,
) -> Result<Effect> {
    match method {
        "echo" => {
            let payload = arguments.pop().ok_or(Error::ValueType("payload"))?;
            Ok(Effect::read(Payload::from_value(payload)?.into_value()?))
        }
        "generation" => Ok(Effect::read(generation.into_value()?)),
        "fail" => Ok(Effect::failed(original_error(), None)),
        _ => Err(Error::UnknownMethod(method.into())),
    }
}
