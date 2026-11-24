//! 模块侧直接Value/Wire转换；实例ID与Host/Guest方向均显式保留
use crate::{Capability, Wire};
use composition_compat::{Error, Result, Value, portable::TransportCapability};

pub(super) fn decode(value: Wire, domain: u64) -> Result<Value> {
    Ok(match value {
        Wire::List(values) => Value::List(
            values
                .into_iter()
                .map(|v| decode(v, domain))
                .collect::<Result<_>>()?,
        ),
        Wire::Map(fields) => Value::Map(
            fields
                .into_iter()
                .map(|(k, v)| Ok((k, decode(v, domain)?)))
                .collect::<Result<_>>()?,
        ),
        Wire::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, decode(v, domain)?)))
                .collect::<Result<_>>()?,
        },
        Wire::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(decode(*value, domain)?),
        },
        Wire::Host(cap) => capability(cap, domain, false)?,
        Wire::Guest(cap) => capability(cap, domain, true)?,
        value => crate::portable::decode(value)?,
    })
}
fn capability(cap: Capability, domain: u64, guest: bool) -> Result<Value> {
    if let Some(contract) = &cap.contract {
        contract.validate()?;
    }
    Ok(Value::Transport(TransportCapability::new(
        domain,
        cap.id,
        guest,
        cap.contract,
    )))
}
pub(super) fn encode(value: Value, domain: u64) -> Result<Wire> {
    Ok(match value {
        Value::List(values) => Wire::List(
            values
                .into_iter()
                .map(|v| encode(v, domain))
                .collect::<Result<_>>()?,
        ),
        Value::Map(fields) => Wire::Map(
            fields
                .into_iter()
                .map(|(k, v)| Ok((k, encode(v, domain)?)))
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Wire::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, encode(v, domain)?)))
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Wire::Variant {
            type_name,
            case,
            value: Box::new(encode(*value, domain)?),
        },
        Value::Transport(cap) => {
            let (id, guest) = cap.target(domain)?;
            let cap = Capability {
                id,
                contract: cap.contract().cloned(),
            };
            if guest {
                Wire::Guest(cap)
            } else {
                Wire::Host(cap)
            }
        }
        Value::Object(_) | Value::Handle(_) => {
            return Err(Error::ValueType("module-owned transport capability"));
        }
        value => crate::portable::encode(value)?,
    })
}
