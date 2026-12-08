//! 不携带调用能力的开放数据树；固定 DTO 仍使用 ComponentValue 派生
use crate::{ComponentValue, Error, Result, Shape, Value};
use std::collections::BTreeMap;

#[path = "data_json.rs"]
mod json;

#[cfg(test)]
#[path = "json_data_tests.rs"]
mod json_tests;

/// 只含数据的动态值。所有转换边界校验有限浮点与最多 64 层嵌套
///
/// Map 的内容不解释为协议标签，不能构造 Record、Variant、Object 或 Handle。
/// `Float` 可在 Rust 中暂时构造非法数值，但跨 Value/JSON 边界时必定拒绝。
#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    /// 空值
    Null,
    /// 布尔数据
    Bool(bool),
    /// 有符号64位整数
    Integer(i64),
    /// 无符号64位整数
    Unsigned(u64),
    /// 边界转换时检查有限性的浮点数据
    Float(f64),
    /// UTF-8文本
    String(String),
    /// 二进制数据，无法隐式进入JSON
    Bytes(Vec<u8>),
    /// 有序数据列表
    List(Vec<Data>),
    /// 无协议标签解释的字符串键数据映射
    Map(BTreeMap<String, Data>),
}

impl Data {
    /// 显式 JSON 边缘的一次遍历转换，省去中间数据树。
    ///
    /// 严格等价于 `Data::from_json(value)?.into_value()`，
    /// 保留数值种类、排序、有限浮点及 64 层深度检查。
    pub fn json_into_value(value: serde_json::Value) -> Result<Value> {
        json::into_value(value, 0)
    }

    /// 显式 JSON 边缘的一次遍历转换，省去中间数据树。
    ///
    /// 严格等价于 `Data::from_value(value)?.into_json()`。
    /// 字节错误延后至全树的数据检查成功后返回，保留原错误次序。
    pub fn json_from_value(value: Value) -> Result<serde_json::Value> {
        let mut has_bytes = false;
        let output = json::from_value(value, 0, &mut has_bytes)?;
        if has_bytes {
            return Err(Error::ValueType("JSON has no bytes type"));
        }
        Ok(output)
    }

    /// 外部 HTTP/配置 JSON 的显式边界，不经过文本或 serde DTO 中转
    ///
    /// JSON 非负整数归为 Unsigned，负整数归为 Integer；JSON 本身不保留整数符号种类。
    pub fn from_json(value: serde_json::Value) -> Result<Self> {
        from_json(value, 0)
    }

    /// 外部 JSON 边界；JSON 无字节类型，因此 Bytes 明确失败，不隐式转数组/base64
    pub fn into_json(self) -> Result<serde_json::Value> {
        into_json(self, 0)
    }
}

impl ComponentValue for Data {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        // Dynamic 是现有契约的开放值形状；能力限制由下列双向转换收紧。
        // 不改变 Value 的 Dynamic 语义，避免把合法通用能力边界降为纯数据。
        Shape::Dynamic
    }

    fn into_value(self) -> Result<Value> {
        into_value(self, 0)
    }

    fn from_value(value: Value) -> Result<Self> {
        from_value(value, 0)
    }
}

fn check_depth(depth: usize) -> Result<()> {
    if depth > 64 {
        return Err(Error::ValueType("Data nesting <= 64"));
    }
    Ok(())
}

fn finite(value: f64) -> Result<f64> {
    if !value.is_finite() {
        return Err(Error::ValueType("finite Data float"));
    }
    Ok(value)
}

fn into_value(data: Data, depth: usize) -> Result<Value> {
    check_depth(depth)?;
    Ok(match data {
        Data::Null => Value::Null,
        Data::Bool(v) => Value::Bool(v),
        Data::Integer(v) => Value::Integer(v),
        Data::Unsigned(v) => Value::Unsigned(v),
        Data::Float(v) => Value::Float(finite(v)?),
        Data::String(v) => Value::String(v),
        Data::Bytes(v) => Value::Bytes(v),
        Data::List(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(into_value(value, depth + 1)?);
            }
            Value::List(output)
        }
        Data::Map(values) => {
            let mut output = BTreeMap::new();
            for (key, value) in values {
                output.insert(key, into_value(value, depth + 1)?);
            }
            Value::Map(output.into())
        }
    })
}

fn from_value(value: Value, depth: usize) -> Result<Data> {
    check_depth(depth)?;
    Ok(match value {
        Value::Null => Data::Null,
        Value::Bool(v) => Data::Bool(v),
        Value::Integer(v) => Data::Integer(v),
        Value::Unsigned(v) => Data::Unsigned(v),
        Value::Float(v) => Data::Float(finite(v)?),
        Value::String(v) => Data::String(v),
        Value::Bytes(v) => Data::Bytes(v),
        Value::List(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(from_value(value, depth + 1)?);
            }
            Data::List(output)
        }
        Value::Map(values) => {
            let mut output = BTreeMap::new();
            for (key, value) in values {
                output.insert(key, from_value(value, depth + 1)?);
            }
            Data::Map(output)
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

fn from_json(value: serde_json::Value, depth: usize) -> Result<Data> {
    check_depth(depth)?;
    Ok(match value {
        serde_json::Value::Null => Data::Null,
        serde_json::Value::Bool(v) => Data::Bool(v),
        serde_json::Value::Number(v) => from_json_number(v)?,
        serde_json::Value::String(v) => Data::String(v),
        serde_json::Value::Array(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(from_json(value, depth + 1)?);
            }
            Data::List(output)
        }
        serde_json::Value::Object(values) => {
            let mut output = BTreeMap::new();
            for (key, value) in values {
                output.insert(key, from_json(value, depth + 1)?);
            }
            Data::Map(output)
        }
    })
}

fn from_json_number(number: serde_json::Number) -> Result<Data> {
    if let Some(value) = number.as_u64() {
        return Ok(Data::Unsigned(value));
    }
    if let Some(value) = number.as_i64() {
        return Ok(Data::Integer(value));
    }
    let value = number.as_f64().ok_or(Error::ValueType("JSON number"))?;
    Ok(Data::Float(finite(value)?))
}

fn into_json(data: Data, depth: usize) -> Result<serde_json::Value> {
    check_depth(depth)?;
    Ok(match data {
        Data::Null => serde_json::Value::Null,
        Data::Bool(v) => serde_json::Value::Bool(v),
        Data::Integer(v) => serde_json::Value::Number(v.into()),
        Data::Unsigned(v) => serde_json::Value::Number(v.into()),
        Data::Float(v) => {
            let number = serde_json::Number::from_f64(finite(v)?)
                .ok_or(Error::ValueType("JSON finite float"))?;
            serde_json::Value::Number(number)
        }
        Data::String(v) => serde_json::Value::String(v),
        Data::Bytes(_) => {
            return Err(Error::ValueType("JSON has no bytes type"));
        }
        Data::List(values) => {
            let mut output = Vec::with_capacity(values.len());
            for value in values {
                output.push(into_json(value, depth + 1)?);
            }
            serde_json::Value::Array(output)
        }
        Data::Map(values) => {
            let mut output = serde_json::Map::new();
            for (key, value) in values {
                output.insert(key, into_json(value, depth + 1)?);
            }
            serde_json::Value::Object(output)
        }
    })
}

/// 固定 DTO 中的二进制字段，明确映射 `Value::Bytes`；`Vec<u8>` 仍是整数 List
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl ComponentValue for Bytes {
    fn shape(_: &mut BTreeMap<String, Shape>) -> Shape {
        Shape::Bytes
    }

    fn into_value(self) -> Result<Value> {
        Ok(Value::Bytes(self.0))
    }

    fn from_value(value: Value) -> Result<Self> {
        let Value::Bytes(bytes) = value else {
            return Err(Error::ValueType("bytes"));
        };
        Ok(Self(bytes))
    }
}
