use crate::{Endpoint, Error, Result};
use std::collections::BTreeMap;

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
    Map(BTreeMap<String, Value>),
    Handle(Endpoint),
    Record {
        type_name: String,
        fields: BTreeMap<String, Value>,
    },
    Variant {
        type_name: String,
        case: String,
        value: Box<Value>,
    },
    Object(crate::Object),
}
impl Value {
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
