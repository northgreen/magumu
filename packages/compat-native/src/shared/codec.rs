//! 模块侧直接Value/Wire转换；实例ID与Host/Guest方向均显式保留
use crate::{Capability, Wire, sdk::Host};
use composition_compat::{Error, Result, Value, portable::TransportCapability};

/// 恢复模块能力时附加本地引用租约，递归覆盖 DTO 与容器
pub(super) fn decode_owned(value: Wire, host: &Host) -> Result<Value> {
    fn retain(value: Value, host: &Host) -> Value {
        match value {
            Value::Transport(cap) => {
                let domain = host.domain();
                let decoded = cap.target(domain).expect("decoded domain");
                let (target, guest) = decoded;
                if guest && target != 0 {
                    Value::Transport(cap.with_lease(host.local_target(target)))
                } else {
                    Value::Transport(cap)
                }
            }
            Value::List(values) => Value::List(
                values
                    .into_iter()
                    .map(|value| retain(value, host))
                    .collect(),
            ),
            Value::Map(fields) => Value::Map(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, retain(value, host)))
                    .collect(),
            ),
            Value::Record { type_name, fields } => Value::Record {
                type_name,
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key, retain(value, host)))
                    .collect(),
            },
            Value::Variant {
                type_name,
                case,
                value,
            } => Value::Variant {
                type_name,
                case,
                value: Box::new(retain(*value, host)),
            },
            value => value,
        }
    }
    Ok(retain(decode(value, host.domain())?, host))
}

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
/// 不含本地租约的协议测试入口；实际传输统一使用 Encoding 批次
#[cfg(test)]
pub(super) fn encode(value: Value, domain: u64) -> Result<Wire> {
    Encoding::default().encode(value, domain)
}

/// 所有参数和递归元素共用一个批次，尚未交付时 Drop 即可回滚
#[derive(Default)]
pub(super) struct Encoding(pub(super) crate::sdk::Exports);
impl Encoding {
    pub(super) fn encode(&mut self, value: Value, domain: u64) -> Result<Wire> {
        Ok(match value {
            Value::List(values) => Wire::List(
                values
                    .into_iter()
                    .map(|v| self.encode(v, domain))
                    .collect::<Result<_>>()?,
            ),
            Value::Map(fields) => Wire::Map(
                fields
                    .into_iter()
                    .map(|(k, v)| Ok((k, self.encode(v, domain)?)))
                    .collect::<Result<_>>()?,
            ),
            Value::Record { type_name, fields } => Wire::Record {
                type_name,
                fields: fields
                    .into_iter()
                    .map(|(k, v)| Ok((k, self.encode(v, domain)?)))
                    .collect::<Result<_>>()?,
            },
            Value::Variant {
                type_name,
                case,
                value,
            } => Wire::Variant {
                type_name,
                case,
                value: Box::new(self.encode(*value, domain)?),
            },
            Value::Transport(cap) => {
                let (id, guest) = cap.target(domain)?;
                if let Some(lease) = cap.lease::<crate::sdk::LocalTarget>() {
                    self.0.retain(lease);
                }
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
                return Err(Error::ValueType(
                    "module-owned transport capability",
                ));
            }
            value => crate::portable::encode(value)?,
        })
    }
}
