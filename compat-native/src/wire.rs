use composition_compat::Contract;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub id: u64,
    pub contract: Option<Contract>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum Wire {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Wire>),
    Map(BTreeMap<String, Wire>),
    Record {
        type_name: String,
        fields: BTreeMap<String, Wire>,
    },
    Variant {
        type_name: String,
        case: String,
        value: Box<Wire>,
    },
    Host(Capability),
    Guest(Capability),
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", deny_unknown_fields)]
pub(crate) enum Request {
    Describe,
    Start {
        request: u64,
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    Poll {
        request: u64,
    },
    Resume {
        request: u64,
        result: std::result::Result<Wire, String>,
    },
    Undo {
        request: u64,
        receipt: u64,
    },
    Release {
        target: u64,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "state", deny_unknown_fields)]
pub(crate) enum Response {
    Description {
        contract: Contract,
    },
    Pending,
    HostCall {
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    Complete {
        result: std::result::Result<Wire, String>,
        receipt: Option<u64>,
    },
    Released,
}
