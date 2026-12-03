//! 只读快照分页在一次ComponentValue转换上执行载荷预算，不再创建JSON文本副本
use super::content::ReadReply;
use composition_compat::{ComponentValue, Error, Result, Shape, Value};
use std::collections::BTreeMap;
#[derive(ComponentValue)]
#[component_value(name = "ui.content.read_reply", version = 2)]
enum Reply {
    Agents(Vec<magumu_orchestration::Agent>),
    Tasks(Vec<magumu_orchestration::Task>),
    Inbox(Vec<magumu_orchestration::Interaction>),
    Messages(Vec<magumu_orchestration::Message>),
    Run(Box<magumu_orchestration::Run>),
}
impl ComponentValue for ReadReply {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Reply::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        let reply = match self {
            Self::Agents(value) => Reply::Agents(value),
            Self::Tasks(value) => Reply::Tasks(value),
            Self::Inbox(value) => Reply::Inbox(value),
            Self::Messages(value) => Reply::Messages(value),
            Self::Run(value) => Reply::Run(value),
        };
        let value = reply.into_value()?;
        check_budget(&value)?;
        Ok(value)
    }
    fn from_value(value: Value) -> Result<Self> {
        check_budget(&value)?;
        Ok(match Reply::from_value(value)? {
            Reply::Agents(value) => Self::Agents(value),
            Reply::Tasks(value) => Self::Tasks(value),
            Reply::Inbox(value) => Self::Inbox(value),
            Reply::Messages(value) => Self::Messages(value),
            Reply::Run(value) => Self::Run(value),
        })
    }
}
fn check_budget(value: &Value) -> Result<()> {
    let mut remaining = 8_388_608usize;
    charge(value, &mut remaining, 0)
}
fn charge(value: &Value, remaining: &mut usize, depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(Error::ValueType("content depth <= 64"));
    }
    let mut debit = |bytes| {
        *remaining = remaining.checked_sub(bytes).ok_or_else(|| {
            Error::InvalidOperation("读取结果超过8MiB，请分页".into())
        })?;
        Ok::<_, Error>(())
    };
    debit(16)?;
    match value {
        Value::String(value) => debit(value.len()),
        Value::Bytes(value) => debit(value.len()),
        Value::List(values) => {
            for value in values {
                charge(value, remaining, depth + 1)?;
            }
            Ok(())
        }
        Value::Map(values) | Value::Record { fields: values, .. } => {
            if let Value::Record { type_name, .. } = value {
                debit(type_name.len())?;
            }
            for (key, value) in values {
                *remaining =
                    remaining.checked_sub(key.len()).ok_or_else(|| {
                        Error::InvalidOperation(
                            "读取结果超过8MiB，请分页".into(),
                        )
                    })?;
                charge(value, remaining, depth + 1)?;
            }
            Ok(())
        }
        Value::Variant {
            type_name,
            case,
            value,
        } => {
            debit(type_name.len().saturating_add(case.len()))?;
            charge(value, remaining, depth + 1)
        }
        Value::Object(_) | Value::Handle(_) => {
            Err(Error::ValueType("read-only content data"))
        }
        _ => Ok(()),
    }
}
