//! 动作参数Schema的结构化表示，逐分支映射且不借助Serde或JSON
use composition_compat::{ComponentValue, InterfaceId, Shape};
use std::collections::BTreeMap;
#[derive(ComponentValue)]
#[component_value(name = "ui.schema.interface", version = 2)]
pub(crate) struct InterfaceData {
    namespace: String,
    name: String,
    major: u32,
}
#[derive(ComponentValue)]
#[component_value(name = "ui.schema.shape", version = 2)]
pub(crate) enum ShapeData {
    Dynamic,
    Null,
    Bool,
    String,
    Bytes,
    Callable,
    Integer { signed: bool, bits: u8 },
    Float { bits: u8 },
    List(Box<ShapeData>),
    Map(Box<ShapeData>),
    Tuple(Vec<ShapeData>),
    Record(BTreeMap<String, ShapeData>),
    Variant(BTreeMap<String, ShapeData>),
    Ref(String),
    Object(InterfaceData),
}
impl From<Shape> for ShapeData {
    fn from(shape: Shape) -> Self {
        match shape {
            Shape::Dynamic => Self::Dynamic,
            Shape::Null => Self::Null,
            Shape::Bool => Self::Bool,
            Shape::String => Self::String,
            Shape::Bytes => Self::Bytes,
            Shape::Callable => Self::Callable,
            Shape::Integer { signed, bits } => Self::Integer { signed, bits },
            Shape::Float { bits } => Self::Float { bits },
            Shape::List(value) => Self::List(Box::new((*value).into())),
            Shape::Map(value) => Self::Map(Box::new((*value).into())),
            Shape::Tuple(values) => {
                Self::Tuple(values.into_iter().map(Into::into).collect())
            }
            Shape::Record(values) => Self::Record(
                values.into_iter().map(|(k, v)| (k, v.into())).collect(),
            ),
            Shape::Variant(values) => Self::Variant(
                values.into_iter().map(|(k, v)| (k, v.into())).collect(),
            ),
            Shape::Ref(value) => Self::Ref(value),
            Shape::Object(value) => Self::Object(InterfaceData {
                namespace: value.namespace,
                name: value.name,
                major: value.major,
            }),
        }
    }
}
impl From<ShapeData> for Shape {
    fn from(shape: ShapeData) -> Self {
        match shape {
            ShapeData::Dynamic => Self::Dynamic,
            ShapeData::Null => Self::Null,
            ShapeData::Bool => Self::Bool,
            ShapeData::String => Self::String,
            ShapeData::Bytes => Self::Bytes,
            ShapeData::Callable => Self::Callable,
            ShapeData::Integer { signed, bits } => {
                Self::Integer { signed, bits }
            }
            ShapeData::Float { bits } => Self::Float { bits },
            ShapeData::List(value) => Self::List(Box::new((*value).into())),
            ShapeData::Map(value) => Self::Map(Box::new((*value).into())),
            ShapeData::Tuple(values) => {
                Self::Tuple(values.into_iter().map(Into::into).collect())
            }
            ShapeData::Record(values) => Self::Record(
                values.into_iter().map(|(k, v)| (k, v.into())).collect(),
            ),
            ShapeData::Variant(values) => Self::Variant(
                values.into_iter().map(|(k, v)| (k, v.into())).collect(),
            ),
            ShapeData::Ref(value) => Self::Ref(value),
            ShapeData::Object(value) => Self::Object(InterfaceId {
                namespace: value.namespace,
                name: value.name,
                major: value.major,
            }),
        }
    }
}
