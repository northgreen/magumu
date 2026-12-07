//! 自动导出对象的无上下文数据方法适配；能力调用使用SDK Host显式委托
use crate::{
    Wire,
    sdk::{Module, NativeEffect},
};
use composition_compat::{Error, ExportObject, Result, Value};
use std::rc::Rc;
impl Module {
    /// 适配自动导出对象的纯数据方法，使用其 portable_contract 作为公开契约
    ///
    /// portable_contract 只排除宿主 Context 和 TypedEffect 方法，
    /// 不按能力 Shape 筛选。调用者须保证所选方法参数和结果为纯数据；
    /// 能力值会在转换时失败，需使用 from_native 或低层 SDK 显式委托。
    /// 参数和结果都会校验契约，调用错误作为结果返回
    pub fn from_export<T: ExportObject>(object: Rc<T>) -> Self {
        Self::new(T::portable_contract(), move |_, method, args| {
            let object = object.clone();
            Box::pin(async move {
                let values = args
                    .into_iter()
                    .map(decode)
                    .collect::<Result<Vec<_>>>()
                    .map_err(|e| e.to_string())?;
                let contract = T::portable_contract();
                contract
                    .check_arguments(&method, &values)
                    .map_err(|e| e.to_string())?;
                let result =
                    object.dispatch_portable(method.clone(), values).await;
                let output = result
                    .and_then(|value| {
                        contract.check_output(&method, &value)?;
                        encode(value)
                    })
                    .map_err(|e| e.to_string());
                Ok(NativeEffect {
                    value: output,
                    undo: None,
                })
            })
        })
    }
}
pub(crate) fn decode(value: Wire) -> Result<Value> {
    Ok(match value {
        Wire::Null => Value::Null,
        Wire::Bool(v) => Value::Bool(v),
        Wire::Integer(v) => Value::Integer(v),
        Wire::Unsigned(v) => Value::Unsigned(v),
        Wire::Float(v) if v.is_finite() => Value::Float(v),
        Wire::Float(_) => return Err(Error::ValueType("finite float")),
        Wire::String(v) => Value::String(v),
        Wire::Bytes(v) => Value::Bytes(v),
        Wire::List(v) => {
            Value::List(v.into_iter().map(decode).collect::<Result<_>>()?)
        }
        Wire::Map(v) => Value::Map(
            v.into_iter()
                .map(|(k, v)| Ok((k, decode(v)?)))
                .collect::<Result<_>>()?,
        ),
        Wire::Record { type_name, fields } => Value::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, decode(v)?)))
                .collect::<Result<_>>()?,
        },
        Wire::Variant {
            type_name,
            case,
            value,
        } => Value::Variant {
            type_name,
            case,
            value: Box::new(decode(*value)?),
        },
        _ => {
            return Err(Error::ValueType(
                "portable data method cannot consume capabilities",
            ));
        }
    })
}
pub(crate) fn encode(value: Value) -> Result<Wire> {
    Ok(match value {
        Value::Null => Wire::Null,
        Value::Bool(v) => Wire::Bool(v),
        Value::Integer(v) => Wire::Integer(v),
        Value::Unsigned(v) => Wire::Unsigned(v),
        Value::Float(v) if v.is_finite() => Wire::Float(v),
        Value::Float(_) => return Err(Error::ValueType("finite float")),
        Value::String(v) => Wire::String(v),
        Value::Bytes(v) => Wire::Bytes(v),
        Value::List(v) => {
            Wire::List(v.into_iter().map(encode).collect::<Result<_>>()?)
        }
        Value::Map(v) => Wire::Map(
            v.into_iter()
                .map(|(k, v)| Ok((k, encode(v)?)))
                .collect::<Result<_>>()?,
        ),
        Value::Record { type_name, fields } => Wire::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, encode(v)?)))
                .collect::<Result<_>>()?,
        },
        Value::Variant {
            type_name,
            case,
            value,
        } => Wire::Variant {
            type_name,
            case,
            value: Box::new(encode(*value)?),
        },
        _ => {
            return Err(Error::ValueType(
                "portable data method cannot return capabilities",
            ));
        }
    })
}
