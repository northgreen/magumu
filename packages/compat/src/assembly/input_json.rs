//! 版本化纯值JSON；保留名义类型及数值身份，拒绝所有能力。
//!
//! 序列化固定输出`{"$composition_input":{"version":1,"value":…}}`。
//! value使用kind/value标签；普通JSON仍作为Data读取，根保留键一旦出现
//! 就必须是完整封装，不能降级回普通Map。含此键的真实Map须用封装表示。
//! 最多32层、65536个值节点、单段1MiB、累计16MiB文本/字节。
//! JSON表示额外限制256层、120万个节点；字节数组元素也计入JSON节点。
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const TAG: &str = "$composition_input";

// ABI Wire属于依赖compat的native包，不能反向依赖；这里仅声明纯值DTO，
// 不包含能力ID或传输方向。serde负责字段、整数范围和标签的严格读取。
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
enum Pure {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Pure>),
    Map(BTreeMap<String, Pure>),
    Record {
        type_name: String,
        fields: BTreeMap<String, Pure>,
    },
    Variant {
        type_name: String,
        case: String,
        value: Box<Pure>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    value: Pure,
}

impl Pure {
    fn from_value(value: Value) -> Result<Self> {
        Ok(match value {
            Value::Null => Self::Null,
            Value::Bool(v) => Self::Bool(v),
            Value::Integer(v) => Self::Integer(v),
            Value::Unsigned(v) => Self::Unsigned(v),
            Value::Float(v) => Self::Float(v),
            Value::String(v) => Self::String(v),
            Value::Bytes(v) => Self::Bytes(v),
            Value::List(v) => Self::List(
                v.into_iter().map(Self::from_value).collect::<Result<_>>()?,
            ),
            Value::Map(v) => Self::Map(Self::fields(v)?),
            Value::Record { type_name, fields } => Self::Record {
                type_name,
                fields: Self::fields(fields)?,
            },
            Value::Variant {
                type_name,
                case,
                value,
            } => Self::Variant {
                type_name,
                case,
                value: Box::new(Self::from_value(*value)?),
            },
            _ => {
                return Err(Error::ValueType("input without capabilities"));
            }
        })
    }

    fn fields(fields: ValueMap) -> Result<BTreeMap<String, Self>> {
        fields
            .into_iter()
            .map(|(k, v)| Ok((k, Self::from_value(v)?)))
            .collect()
    }

    fn into_value(self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(v) => Value::Bool(v),
            Self::Integer(v) => Value::Integer(v),
            Self::Unsigned(v) => Value::Unsigned(v),
            Self::Float(v) => Value::Float(v),
            Self::String(v) => Value::String(v),
            Self::Bytes(v) => Value::Bytes(v),
            Self::List(v) => {
                Value::List(v.into_iter().map(Self::into_value).collect())
            }
            Self::Map(v) => Value::Map(Self::values(v)),
            Self::Record { type_name, fields } => Value::Record {
                type_name,
                fields: Self::values(fields),
            },
            Self::Variant {
                type_name,
                case,
                value,
            } => Value::Variant {
                type_name,
                case,
                value: Box::new(value.into_value()),
            },
        }
    }

    fn values(fields: BTreeMap<String, Self>) -> ValueMap {
        fields
            .into_iter()
            .map(|(k, v)| (k, v.into_value()))
            .collect()
    }
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    bytes: usize,
}

impl Budget {
    fn blob(&mut self, len: usize) -> Result<()> {
        self.bytes = self.bytes.saturating_add(len);
        if len > 1_048_576 || self.bytes > 16_777_216 {
            return Err(Error::ValueType("input blob budget"));
        }
        Ok(())
    }

    fn check(&mut self, value: &Value, depth: usize) -> Result<()> {
        self.nodes += 1;
        if depth > 32 || self.nodes > 65_536 {
            return Err(Error::ValueType("input depth/node budget"));
        }
        match value {
            Value::Float(v) if !v.is_finite() => {
                Err(Error::ValueType("finite input float"))
            }
            Value::String(v) => self.blob(v.len()),
            Value::Bytes(v) => self.blob(v.len()),
            Value::List(v) => {
                for value in v {
                    self.check(value, depth + 1)?;
                }
                Ok(())
            }
            Value::Map(v) => self.fields(v, depth),
            Value::Record { type_name, fields } => {
                self.blob(type_name.len())?;
                self.fields(fields, depth)
            }
            Value::Variant {
                type_name,
                case,
                value,
            } => {
                self.blob(type_name.len())?;
                self.blob(case.len())?;
                self.check(value, depth + 1)
            }
            Value::Handle(_) | Value::Object(_) | Value::Transport(_) => {
                Err(Error::ValueType("input without capabilities"))
            }
            _ => Ok(()),
        }
    }

    fn fields(&mut self, fields: &ValueMap, depth: usize) -> Result<()> {
        for (key, value) in fields {
            self.blob(key.len())?;
            self.check(value, depth + 1)?;
        }
        Ok(())
    }
}

// 在构造DOM和DTO前限制外部JSON分配；重复字段在此拒绝，不能先被Map覆盖。
struct JsonSeed<'a> {
    budget: &'a mut Budget,
    depth: usize,
}

impl<'de> serde::de::DeserializeSeed<'de> for JsonSeed<'_> {
    type Value = serde_json::Value;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        self.budget.nodes += 1;
        if self.depth > 256 || self.budget.nodes > 1_200_000 {
            return Err(serde::de::Error::custom("input JSON depth/nodes"));
        }
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for JsonSeed<'_> {
    type Value = serde_json::Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("bounded input JSON without duplicate fields")
    }

    fn visit_unit<E: serde::de::Error>(
        self,
    ) -> std::result::Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_bool<E: serde::de::Error>(
        self,
        v: bool,
    ) -> std::result::Result<Self::Value, E> {
        Ok(v.into())
    }

    fn visit_i64<E: serde::de::Error>(
        self,
        v: i64,
    ) -> std::result::Result<Self::Value, E> {
        Ok(v.into())
    }

    fn visit_u64<E: serde::de::Error>(
        self,
        v: u64,
    ) -> std::result::Result<Self::Value, E> {
        Ok(v.into())
    }

    fn visit_f64<E: serde::de::Error>(
        self,
        v: f64,
    ) -> std::result::Result<Self::Value, E> {
        serde_json::Number::from_f64(v)
            .map(serde_json::Value::Number)
            .ok_or_else(|| E::custom("finite input float"))
    }

    fn visit_str<E: serde::de::Error>(
        self,
        v: &str,
    ) -> std::result::Result<Self::Value, E> {
        self.visit_string(v.to_owned())
    }

    fn visit_string<E: serde::de::Error>(
        self,
        v: String,
    ) -> std::result::Result<Self::Value, E> {
        self.budget.blob(v.len()).map_err(E::custom)?;
        Ok(v.into())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut values = Vec::new();
        while let Some(v) = seq.next_element_seed(JsonSeed {
            budget: self.budget,
            depth: self.depth + 1,
        })? {
            values.push(v);
        }
        Ok(serde_json::Value::Array(values))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            self.budget
                .blob(key.len())
                .map_err(serde::de::Error::custom)?;
            if values.contains_key(&key) {
                return Err(serde::de::Error::custom("duplicate input field"));
            }
            let value = map.next_value_seed(JsonSeed {
                budget: self.budget,
                depth: self.depth + 1,
            })?;
            values.insert(key, value);
        }
        Ok(serde_json::Value::Object(values))
    }
}

/// 序列化无能力纯值为v1封装；保留Bytes、名义类型及整数身份
pub fn serialize<S: serde::Serializer>(
    value: &Value,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    Budget::default()
        .check(value, 0)
        .map_err(serde::ser::Error::custom)?;
    let envelope = Envelope {
        version: 1,
        value: Pure::from_value(value.clone())
            .map_err(serde::ser::Error::custom)?,
    };
    use serde::de::DeserializeSeed;
    let raw = serde_json::to_value(BTreeMap::from([(TAG, envelope)]))
        .map_err(serde::ser::Error::custom)?;
    JsonSeed {
        budget: &mut Budget::default(),
        depth: 0,
    }
    .deserialize(raw)
    .map_err(serde::ser::Error::custom)?
    .serialize(serializer)
}

/// 读取严格v1封装或普通JSON；未知字段和能力标签均失败
pub fn deserialize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Value, D::Error> {
    use serde::de::DeserializeSeed;
    let mut raw = JsonSeed {
        budget: &mut Budget::default(),
        depth: 0,
    }
    .deserialize(deserializer)?;
    let value = if raw.get(TAG).is_some() {
        if raw.as_object().map(|v| v.len()) != Some(1) {
            return Err(serde::de::Error::custom("input envelope fields"));
        }
        let envelope: Envelope = serde_json::from_value(raw[TAG].take())
            .map_err(serde::de::Error::custom)?;
        if envelope.version != 1 {
            return Err(serde::de::Error::custom("input version must be 1"));
        }
        envelope.value.into_value()
    } else {
        Data::from_json(raw)
            .and_then(ComponentValue::into_value)
            .map_err(serde::de::Error::custom)?
    };
    Budget::default()
        .check(&value, 0)
        .map_err(serde::de::Error::custom)?;
    Ok(value)
}
