use crate::{Endpoint, Error, Result};
mod map;
pub use map::ValueMap;

/// Owned cross-language values. Handles retain local callable objects; no raw
/// addresses, interpreter objects or serialized JSON are required in-process.
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Map(ValueMap),
    Handle(Endpoint),
    Record {
        type_name: String,
        fields: ValueMap,
    },
    Variant {
        type_name: String,
        case: String,
        value: Box<Value>,
    },
    Object(crate::Object),
}
impl Value {
    /// 返回值里的可调用能力继承签发租约，转交第三方也不能越过撤销
    pub(crate) fn with_grants(self, grants: &[crate::CapabilityGrant]) -> Self {
        if grants.is_empty() {
            return self;
        }
        match self {
            Self::Object(object) => Self::Object(object.with_grants(grants.to_vec())),
            Self::Handle(endpoint) => Self::Handle(endpoint.with_grants(grants.to_vec())),
            Self::List(values) => Self::List(
                values
                    .into_iter()
                    .map(|value| value.with_grants(grants))
                    .collect(),
            ),
            Self::Map(fields) => Self::Map(
                fields
                    .into_iter()
                    .map(|(name, value)| (name, value.with_grants(grants)))
                    .collect(),
            ),
            Self::Record { type_name, fields } => Self::Record {
                type_name,
                fields: fields
                    .into_iter()
                    .map(|(name, value)| (name, value.with_grants(grants)))
                    .collect(),
            },
            Self::Variant {
                type_name,
                case,
                value,
            } => Self::Variant {
                type_name,
                case,
                value: Box::new(value.with_grants(grants)),
            },
            value => value,
        }
    }
    pub fn string(&self) -> Result<&str> {
        match self {
            Self::String(v) => Ok(v),
            _ => Err(Error::ValueType("string")),
        }
    }
    pub fn handle(&self) -> Result<&Endpoint> {
        match self {
            Self::Handle(v) => Ok(v),
            _ => Err(Error::ValueType("handle")),
        }
    }
}
