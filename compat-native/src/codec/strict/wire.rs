use super::{Object, object};
use crate::wire::{Capability, Wire, binary};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityFields {
    id: u64,
    #[serde(deserialize_with = "super::optional_contract")]
    contract: Option<composition_compat::Contract>,
}
impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields: CapabilityFields = object(deserializer)?;
        Ok(Self {
            id: fields.id,
            contract: fields.contract,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
enum WireFields {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Bytes(#[serde(with = "binary")] Vec<u8>),
    List(Vec<Wire>),
    Map(BTreeMap<String, Wire>),
    Record(Object<RecordFields>),
    Variant(Object<VariantFields>),
    Host(Capability),
    Guest(Capability),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordFields {
    type_name: String,
    fields: BTreeMap<String, Wire>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VariantFields {
    type_name: String,
    case: String,
    value: Box<Wire>,
}

impl<'de> Deserialize<'de> for Wire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields: WireFields = object(deserializer)?;
        Ok(fields.into())
    }
}
impl From<WireFields> for Wire {
    fn from(fields: WireFields) -> Self {
        match fields {
            WireFields::Null => Self::Null,
            WireFields::Bool(value) => Self::Bool(value),
            WireFields::Integer(value) => Self::Integer(value),
            WireFields::Unsigned(value) => Self::Unsigned(value),
            WireFields::Float(value) => Self::Float(value),
            WireFields::String(value) => Self::String(value),
            WireFields::Bytes(value) => Self::Bytes(value),
            WireFields::List(value) => Self::List(value),
            WireFields::Map(value) => Self::Map(value),
            WireFields::Record(Object(fields)) => Self::Record {
                type_name: fields.type_name,
                fields: fields.fields,
            },
            WireFields::Variant(Object(fields)) => Self::Variant {
                type_name: fields.type_name,
                case: fields.case,
                value: fields.value,
            },
            WireFields::Host(value) => Self::Host(value),
            WireFields::Guest(value) => Self::Guest(value),
        }
    }
}

// The request/response enums keep their existing derive and field definitions.
// Only their root container needs this extra guard; Wire and Contract fields
// already have their own readers, including when Serde buffers enum content.
impl super::super::ProtocolDecode for crate::wire::Request {
    fn decode_payload(bytes: &[u8]) -> super::super::Result<Self> {
        super::from_map(bytes)
    }
}
impl super::super::ProtocolDecode for crate::wire::Response {
    fn decode_payload(bytes: &[u8]) -> super::super::Result<Self> {
        super::from_map(bytes)
    }
}
