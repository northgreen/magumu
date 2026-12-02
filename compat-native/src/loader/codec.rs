//! 宿主 Value 与 Wire 的实例内转换；纯数据保留名义身份，能力按委托表解析
//! Host 编码登记句柄，Host 回传仅查表；Guest 解码建立共享目标租约并保活代码
use super::*;
pub(super) fn encode(value: Value, scope: &mut Scope) -> Result<Wire> {
    Ok(match value {
        Value::Transport(_) => {
            return Err(Error::ValueType("decoded host capability"));
        }
        Value::Null => Wire::Null,
        Value::Bool(v) => Wire::Bool(v),
        Value::Integer(v) => Wire::Integer(v),
        Value::Unsigned(v) => Wire::Unsigned(v),
        Value::Float(v) if v.is_finite() => Wire::Float(v),
        Value::Float(_) => return Err(Error::ValueType("finite float")),
        Value::String(v) => Wire::String(v),
        Value::Bytes(v) => Wire::Bytes(v),
        Value::List(values) => Wire::List(
            values
                .into_iter()
                .map(|v| encode(v, scope))
                .collect::<Result<_>>()?,
        ),
        Value::Map(values) => Wire::Map(
            values
                .into_iter()
                .map(|(k, v)| Ok((k, encode(v, scope)?)))
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Wire::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, encode(v, scope)?)))
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Wire::Variant {
            type_name,
            case,
            value: Box::new(encode(*value, scope)?),
        },
        v @ (Value::Object(_) | Value::Handle(_)) => {
            scope.next = scope.next.checked_add(1).ok_or(Error::Closed)?;
            let contract = if let Value::Object(o) = &v {
                Some(o.contract().clone())
            } else {
                None
            };
            let id = scope.next;
            scope.handles.insert(id, v);
            Wire::Host(Capability { id, contract })
        }
    })
}
pub(super) fn decode(
    value: Wire,
    session: &Rc<Session>,
    scope: &Rc<RefCell<Scope>>,
    executor: &LocalExecutor,
    owner: &composition_core::ActivationOwner,
) -> Result<Value> {
    Ok(match value {
        Wire::Null => Value::Null,
        Wire::Bool(v) => Value::Bool(v),
        Wire::Integer(v) => Value::Integer(v),
        Wire::Unsigned(v) => Value::Unsigned(v),
        Wire::Float(v) if v.is_finite() => Value::Float(v),
        Wire::Float(_) => return Err(Error::ValueType("finite float")),
        Wire::String(v) => Value::String(v),
        Wire::Bytes(v) => Value::Bytes(v),
        Wire::List(values) => Value::List(
            values
                .into_iter()
                .map(|v| decode(v, session, scope, executor, owner))
                .collect::<Result<_>>()?,
        ),
        Wire::Map(values) => Value::Map(
            values
                .into_iter()
                .map(|(k, v)| {
                    Ok((k, decode(v, session, scope, executor, owner)?))
                })
                .collect::<Result<_>>()?,
        ),
        Wire::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| {
                    Ok((k, decode(v, session, scope, executor, owner)?))
                })
                .collect::<Result<_>>()?,
        },
        Wire::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(decode(*value, session, scope, executor, owner)?),
        },
        Wire::Host(cap) => scope
            .borrow()
            .handles
            .get(&cap.id)
            .cloned()
            .ok_or(Error::Closed)?,
        Wire::Guest(cap) => {
            let Some(contract) = cap.contract else {
                return Ok(Value::Handle(guest_callback(
                    session.clone(),
                    cap.id,
                    executor.clone(),
                    owner.clone(),
                )?));
            };
            Value::Object(guest_object(
                session.clone(),
                cap.id,
                contract,
                executor.clone(),
                owner.clone(),
            )?)
        }
    })
}
