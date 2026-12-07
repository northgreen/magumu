//! 共享契约类型的原生专用读取器，不改变其他兼容层路径的 Serde 行为
//! Contract/Shape 的嵌套结构逐层进入 map visitor，变体载荷也不能位置化
use super::{Object, object};
use composition_compat::{Contract, InterfaceId, Method, Shape};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

pub(super) struct ContractObject(pub Contract);
impl<'de> Deserialize<'de> for ContractObject {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        decode(deserializer).map(Self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContractFields {
    interface: Object<InterfaceFields>,
    types: BTreeMap<String, ShapeObject>,
    methods: BTreeMap<String, Object<MethodFields>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InterfaceFields {
    namespace: String,
    name: String,
    major: u32,
}
impl From<InterfaceFields> for InterfaceId {
    fn from(fields: InterfaceFields) -> Self {
        Self {
            namespace: fields.namespace,
            name: fields.name,
            major: fields.major,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MethodFields {
    arguments: Vec<ShapeObject>,
    output: ShapeObject,
}
impl From<MethodFields> for Method {
    fn from(fields: MethodFields) -> Self {
        Self {
            arguments: fields
                .arguments
                .into_iter()
                .map(|shape| shape.0)
                .collect(),
            output: fields.output.0,
        }
    }
}

pub(super) fn decode<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Contract, D::Error> {
    let fields: ContractFields = object(deserializer)?;
    Ok(Contract {
        interface: fields.interface.0.into(),
        types: shape_fields(fields.types),
        methods: fields
            .methods
            .into_iter()
            .map(|(key, method)| (key, method.0.into()))
            .collect(),
    })
}

pub(super) struct ShapeObject(pub Shape);
impl<'de> Deserialize<'de> for ShapeObject {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        let shape: ShapeFields = object(deserializer)?;
        Ok(Self(shape.into()))
    }
}

// 结构变体载荷也需要 Object 读取器，Serde 可能在确定所属分支前已缓存载荷
#[derive(Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
enum ShapeFields {
    Dynamic,
    Null,
    Bool,
    Integer(Object<IntegerFields>),
    Float(Object<FloatFields>),
    String,
    Bytes,
    List(Box<ShapeObject>),
    Map(Box<ShapeObject>),
    Tuple(Vec<ShapeObject>),
    Record(BTreeMap<String, ShapeObject>),
    Variant(BTreeMap<String, ShapeObject>),
    Ref(String),
    Callable,
    Object(Object<InterfaceFields>),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntegerFields {
    signed: bool,
    bits: u8,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FloatFields {
    bits: u8,
}

fn shape_fields(
    fields: BTreeMap<String, ShapeObject>,
) -> BTreeMap<String, Shape> {
    fields
        .into_iter()
        .map(|(key, shape)| (key, shape.0))
        .collect()
}
impl From<ShapeFields> for Shape {
    fn from(shape: ShapeFields) -> Self {
        match shape {
            ShapeFields::Dynamic => Self::Dynamic,
            ShapeFields::Null => Self::Null,
            ShapeFields::Bool => Self::Bool,
            ShapeFields::Integer(Object(fields)) => Self::Integer {
                signed: fields.signed,
                bits: fields.bits,
            },
            ShapeFields::Float(Object(fields)) => {
                Self::Float { bits: fields.bits }
            }
            ShapeFields::String => Self::String,
            ShapeFields::Bytes => Self::Bytes,
            ShapeFields::List(shape) => Self::List(Box::new(shape.0)),
            ShapeFields::Map(shape) => Self::Map(Box::new(shape.0)),
            ShapeFields::Tuple(shapes) => {
                Self::Tuple(shapes.into_iter().map(|shape| shape.0).collect())
            }
            ShapeFields::Record(fields) => Self::Record(shape_fields(fields)),
            ShapeFields::Variant(fields) => Self::Variant(shape_fields(fields)),
            ShapeFields::Ref(name) => Self::Ref(name),
            ShapeFields::Callable => Self::Callable,
            ShapeFields::Object(Object(fields)) => Self::Object(fields.into()),
        }
    }
}

pub(super) fn interface<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<InterfaceId, D::Error> {
    object::<_, InterfaceFields>(deserializer).map(Into::into)
}

pub(super) fn method<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Method, D::Error> {
    object::<_, MethodFields>(deserializer).map(Into::into)
}
