//! JSON数据编解码；不将能力、字节或名义类型隐式抹成JSON
use crate::{Error, Result, Value};
/// 解析不超过16MiB及64层的数据JSON，非法文本返回InvalidValue
///
/// 优先采用i64整数分支，再尝试u64；对象始终是Map，不能编码能力
pub fn json_decode(input: &str) -> Result<Value> {
    if input.len() > 16_777_216 {
        return Err(Error::InvalidValue {
            path: "json".into(),
            expected: "JSON不超过16MiB".into(),
        });
    }
    let data =
        serde_json::from_str(input).map_err(|error| Error::InvalidValue {
            path: "json".into(),
            expected: error.to_string(),
        })?;
    decode(data, 0)
}
fn decode(value: serde_json::Value, depth: usize) -> Result<Value> {
    if depth > 64 {
        return Err(Error::ValueType("JSON depth <= 64"));
    }
    Ok(match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(value) => Value::Bool(value),
        serde_json::Value::String(value) => Value::String(value),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Value::Integer(value)
            } else if let Some(value) = value.as_u64() {
                Value::Unsigned(value)
            } else {
                Value::Float(
                    value
                        .as_f64()
                        .ok_or(Error::ValueType("finite JSON number"))?,
                )
            }
        }
        serde_json::Value::Array(values) => Value::List(
            values
                .into_iter()
                .map(|value| decode(value, depth + 1))
                .collect::<Result<_>>()?,
        ),
        serde_json::Value::Object(values) => Value::Map(
            values
                .into_iter()
                .map(|(key, value)| Ok((key, decode(value, depth + 1)?)))
                .collect::<Result<crate::ValueMap>>()?,
        ),
    })
}
/// 消费纯数据Value输出最多16MiB的JSON；拒绝能力、字节、名义值和非有限数
pub fn json_encode(value: Value) -> Result<String> {
    let data = encode(value, 0)?;
    let result = serde_json::to_string(&data)
        .map_err(|_| Error::ValueType("JSON data"))?;
    if result.len() > 16_777_216 {
        return Err(Error::ValueType("JSON <= 16MiB"));
    }
    Ok(result)
}
fn encode(value: Value, depth: usize) -> Result<serde_json::Value> {
    if depth > 64 {
        return Err(Error::ValueType("JSON depth <= 64"));
    }
    Ok(match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(value) => value.into(),
        Value::String(value) => value.into(),
        Value::Integer(value) => value.into(),
        Value::Unsigned(value) => value.into(),
        Value::Float(value) if value.is_finite() => {
            if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
                serde_json::Value::from(value as i64)
            } else {
                serde_json::Value::Number(
                    serde_json::Number::from_f64(value)
                        .ok_or(Error::ValueType("finite JSON number"))?,
                )
            }
        }
        Value::List(values) => serde_json::Value::Array(
            values
                .into_iter()
                .map(|value| encode(value, depth + 1))
                .collect::<Result<_>>()?,
        ),
        Value::Map(values) => serde_json::Value::Object(
            values
                .into_iter()
                .map(|(key, value)| Ok((key, encode(value, depth + 1)?)))
                .collect::<Result<_>>()?,
        ),
        _ => {
            return Err(Error::ValueType(
                "JSON data without capabilities, bytes or nominal types",
            ));
        }
    })
}
