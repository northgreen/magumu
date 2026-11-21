use composition_compat::Contract;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: u64,
    pub contract: Option<Contract>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Wire {
    #[serde(rename = "Null")]
    Null,
    #[serde(rename = "Bool")]
    Bool(bool),
    #[serde(rename = "Integer")]
    Integer(i64),
    #[serde(rename = "Unsigned")]
    Unsigned(u64),
    #[serde(rename = "Float")]
    Float(f64),
    #[serde(rename = "String")]
    String(String),
    #[serde(rename = "Bytes")]
    Bytes(#[serde(with = "binary")] Vec<u8>),
    #[serde(rename = "List")]
    List(Vec<Wire>),
    #[serde(rename = "Map")]
    Map(BTreeMap<String, Wire>),
    #[serde(rename = "Record")]
    Record {
        type_name: String,
        fields: BTreeMap<String, Wire>,
    },
    #[serde(rename = "Variant")]
    Variant {
        type_name: String,
        case: String,
        value: Box<Wire>,
    },
    #[serde(rename = "Host")]
    Host(Capability),
    #[serde(rename = "Guest")]
    Guest(Capability),
}
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "operation", deny_unknown_fields)]
pub(crate) enum Request {
    #[serde(rename = "Describe")]
    Describe {},
    #[serde(rename = "Start")]
    Start {
        request: u64,
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    #[serde(rename = "Poll")]
    Poll { request: u64 },
    #[serde(rename = "Resume")]
    Resume {
        request: u64,
        result: std::result::Result<Wire, String>,
    },
    #[serde(rename = "Undo")]
    Undo { request: u64, receipt: u64 },
    #[serde(rename = "Release")]
    Release { target: u64 },
}
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "state", deny_unknown_fields)]
pub(crate) enum Response {
    #[serde(rename = "Description")]
    Description {
        #[serde(deserialize_with = "crate::codec::strict::contract")]
        contract: Contract,
    },
    #[serde(rename = "Pending")]
    Pending {},
    #[serde(rename = "HostCall")]
    HostCall {
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    #[serde(rename = "Complete")]
    Complete {
        result: std::result::Result<Wire, String>,
        #[serde(deserialize_with = "required_option")]
        receipt: Option<u64>,
    },
    #[serde(rename = "Released")]
    Released {},
}

// Serde normally accepts a missing Option field as None. Capability descriptors
// and completion receipts must be explicitly present, even when their value is
// nil, so a damaged envelope cannot silently erase this protocol information.
pub(crate) fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

// Unlike serde_bytes' permissive visitor, ABI bytes must use MessagePack bin,
// never a string or an integer array. This keeps the wire representation unique.
pub(crate) mod binary {
    use serde::{
        Deserializer, Serializer,
        de::{self, Visitor},
    };
    use std::fmt;

    pub(crate) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serde_bytes::serialize(bytes, serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        // Human-readable support is only used by the independent legacy JSON
        // benchmark; the ABI always creates a binary MessagePack deserializer.
        if deserializer.is_human_readable() {
            return <serde_bytes::ByteBuf as serde::Deserialize>::deserialize(deserializer)
                .map(serde_bytes::ByteBuf::into_vec);
        }
        struct Binary;
        impl<'de> Visitor<'de> for Binary {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("MessagePack bin")
            }
            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
                Ok(bytes.to_vec())
            }
            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<Vec<u8>, E> {
                Ok(bytes)
            }
        }
        deserializer.deserialize_byte_buf(Binary)
    }
}
