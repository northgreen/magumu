//! 显式 JSON 转换复用 Data 检查规则，直接构造目标树。
use super::{check_depth, finite, from_json_number};
use crate::{ComponentValue, Error, Result, Value};
use serde_json::Value as Json;

pub(super) fn into_value(value: Json, depth: usize) -> Result<Value> {
    check_depth(depth)?;
    Ok(match value {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::Bool(value),
        Json::Number(value) => from_json_number(value)?.into_value()?,
        Json::String(value) => Value::String(value),
        Json::Array(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(into_value(value, depth + 1)?);
            }
            Value::List(output)
        }
        Json::Object(values) => {
            let mut output = Vec::with_capacity(values.len());
            for (key, value) in values {
                output.push((key, into_value(value, depth + 1)?));
            }
            Value::Map(output.into_iter().collect())
        }
    })
}

pub(super) fn from_value(
    value: Value,
    depth: usize,
    has_bytes: &mut bool,
) -> Result<Json> {
    check_depth(depth)?;
    Ok(match value {
        Value::Null => Json::Null,
        Value::Bool(value) => Json::Bool(value),
        Value::Integer(value) => Json::Number(value.into()),
        Value::Unsigned(value) => Json::Number(value.into()),
        Value::Float(value) => Json::Number(
            serde_json::Number::from_f64(finite(value)?)
                .ok_or(Error::ValueType("JSON finite float"))?,
        ),
        Value::String(value) => Json::String(value),
        Value::Bytes(_) => {
            // 先完成原 from_value 的检查；占位值始终随字节错误丢弃。
            *has_bytes = true;
            Json::Null
        }
        Value::List(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(from_value(value, depth + 1, has_bytes)?);
            }
            Json::Array(output)
        }
        Value::Map(values) => {
            let mut output = serde_json::Map::new();
            for (key, value) in values {
                output.insert(key, from_value(value, depth + 1, has_bytes)?);
            }
            Json::Object(output)
        }
        Value::Object(_)
        | Value::Handle(_)
        | Value::Transport(_)
        | Value::Record { .. }
        | Value::Variant { .. } => {
            return Err(Error::ValueType(
                "Data without capabilities or nominal values",
            ));
        }
    })
}
