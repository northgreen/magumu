//! 动态参数只允许无能力的数据树，显式递归转换不使用JSON文本或Serde DTO中转
use composition_compat::{ComponentValue, Data, Result, Shape, Value};
use std::collections::BTreeMap;

/// 当前用户键位配置与动作参数支持的严格JSON数据子集
///
/// JSON值本身无法携带Object/Handle；解码先经过Data的能力与深度校验。
/// 字节属于Data但不属于此子集，解码明确拒绝，不隐式降为整数数组。
#[derive(Clone, Debug)]
pub(crate) struct DataTree(pub serde_json::Value);

impl ComponentValue for DataTree {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Data::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        Data::from_json(self.0)?.into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(Self(Data::from_value(value)?.into_json()?))
    }
}

/// 保留用户JSON数据子集的既有字节预算，但不分配编码结果
pub(crate) fn size(value: &serde_json::Value) -> usize {
    size_at(value, 0)
}

fn size_at(value: &serde_json::Value, depth: usize) -> usize {
    if depth > 64 {
        return usize::MAX;
    }
    match value {
        serde_json::Value::Null => 4,
        serde_json::Value::Bool(true) => 4,
        serde_json::Value::Bool(false) => 5,
        serde_json::Value::Number(value) => value.to_string().len(),
        serde_json::Value::String(text) => string_size(text),
        serde_json::Value::Array(values) => values
            .iter()
            .fold(2usize, |n, v| n.saturating_add(size_at(v, depth + 1)))
            .saturating_add(values.len().saturating_sub(1)),
        serde_json::Value::Object(values) => values
            .iter()
            .fold(2usize, |n, (k, v)| {
                n.saturating_add(string_size(k))
                    .saturating_add(size_at(v, depth + 1))
                    .saturating_add(1)
            })
            .saturating_add(values.len().saturating_sub(1)),
    }
}

pub(crate) fn string_size(text: &str) -> usize {
    text.bytes().fold(2usize, |n, byte| {
        n.saturating_add(match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
            0..=31 => 6,
            _ => 1,
        })
    })
}

/// 内容缓存标识直接遍历数据树，不构造JSON文本或临时DTO
pub(crate) fn hash(
    value: &serde_json::Value,
    state: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash;
    std::mem::discriminant(value).hash(state);
    match value {
        serde_json::Value::Null => {}
        serde_json::Value::Bool(value) => value.hash(state),
        serde_json::Value::Number(value) => value.hash(state),
        serde_json::Value::String(value) => value.hash(state),
        serde_json::Value::Array(values) => {
            values.len().hash(state);
            for value in values {
                hash(value, state);
            }
        }
        serde_json::Value::Object(values) => {
            values.len().hash(state);
            for (key, value) in values {
                key.hash(state);
                hash(value, state);
            }
        }
    }
}

pub(crate) fn hash_protocol(
    value: &Value,
    state: &mut impl std::hash::Hasher,
) -> Result<()> {
    use std::hash::Hash;
    std::mem::discriminant(value).hash(state);
    match value {
        Value::Null => {}
        Value::Bool(value) => value.hash(state),
        Value::Integer(value) => value.hash(state),
        Value::Unsigned(value) => value.hash(state),
        Value::Float(value) => value.to_bits().hash(state),
        Value::String(value) => value.hash(state),
        Value::Bytes(value) => value.hash(state),
        Value::List(values) => {
            values.len().hash(state);
            for value in values {
                hash_protocol(value, state)?;
            }
        }
        Value::Map(values) | Value::Record { fields: values, .. } => {
            if let Value::Record { type_name, .. } = value {
                type_name.hash(state);
            }
            values.len().hash(state);
            for (key, value) in values {
                key.hash(state);
                hash_protocol(value, state)?;
            }
        }
        Value::Variant {
            type_name,
            case,
            value,
        } => {
            type_name.hash(state);
            case.hash(state);
            hash_protocol(value, state)?;
        }
        Value::Object(_) | Value::Handle(_) | Value::Transport(_) => {
            return Err(composition_compat::Error::ValueType("data cache key"));
        }
    }
    Ok(())
}
