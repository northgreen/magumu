//! 在转 Value 之前检查每层对象的重复键，避免合并丢失歧义证据。
use serde::{
    Deserialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::fmt;

struct Unique(Value);
/// Serde直接入口同样保留重复键检查，不能先经过普通Value吞掉重复。
pub fn deserialize<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Value, D::Error> {
    Unique::deserialize(d).map(|value| value.0)
}
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Self, D::Error> {
        d.deserialize_any(UniqueVisitor)
    }
}
struct UniqueVisitor;
impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Unique;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON without duplicate object keys")
    }
    fn visit_map<M: MapAccess<'de>>(
        self,
        mut map: M,
    ) -> Result<Unique, M::Error> {
        let mut output = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if output.contains_key(&key) {
                return Err(de::Error::custom("duplicate JSON key"));
            }
            output.insert(key, map.next_value::<Unique>()?.0);
        }
        Ok(Unique(Value::Object(output)))
    }
    fn visit_seq<S: SeqAccess<'de>>(
        self,
        mut seq: S,
    ) -> Result<Unique, S::Error> {
        let mut output = Vec::new();
        while let Some(value) = seq.next_element::<Unique>()? {
            output.push(value.0);
        }
        Ok(Unique(Value::Array(output)))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
        Ok(Unique(Value::String(v.into())))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
        Ok(Unique(Value::String(v)))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
        Ok(Unique(Value::Bool(v)))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
        Ok(Unique(Value::Number(v.into())))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
        Ok(Unique(Value::Number(v.into())))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
        serde_json::Number::from_f64(v)
            .map(|v| Unique(Value::Number(v)))
            .ok_or_else(|| de::Error::custom("invalid number"))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
        Ok(Unique(Value::Null))
    }
}
/// 严格 JSON 值入口；递归拒绝重复对象键。
pub fn parse(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str::<Unique>(text).map(|v| v.0)
}
