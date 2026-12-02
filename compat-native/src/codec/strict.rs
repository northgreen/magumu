//! 协议根与嵌套 schema 的 map-only 解码，包含 Serde 枚举缓冲过的内容
//!
//! 仅检查外层不够：相邻标签枚举会缓存载荷并独立重读。所有嵌套协议对象
//! 也必须进入 map visitor，正常 List/Tuple/arguments 序列不受影响
mod contract;
mod wire;

use serde::{Deserialize, Deserializer, de};
use std::fmt;

fn from_map<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> super::Result<T> {
    object(&mut rmp_serde::Deserializer::new(bytes))
        .map_err(|error| super::CodecError::Schema(error.to_string()))
}

impl super::ProtocolDecode for crate::Wire {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        from_map(bytes)
    }
}
impl super::ProtocolDecode for crate::Capability {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        from_map(bytes)
    }
}
impl super::ProtocolDecode for composition_compat::Contract {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        contract(&mut rmp_serde::Deserializer::new(bytes))
            .map_err(|error| super::CodecError::Schema(error.to_string()))
    }
}
impl super::ProtocolDecode for composition_compat::Shape {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        let shape: contract::ShapeObject = rmp_serde::from_slice(bytes)
            .map_err(|error| super::CodecError::Schema(error.to_string()))?;
        Ok(shape.0)
    }
}
impl super::ProtocolDecode for composition_compat::InterfaceId {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        contract::interface(&mut rmp_serde::Deserializer::new(bytes))
            .map_err(|error| super::CodecError::Schema(error.to_string()))
    }
}
impl super::ProtocolDecode for composition_compat::Method {
    fn decode_payload(bytes: &[u8]) -> super::Result<Self> {
        contract::method(&mut rmp_serde::Deserializer::new(bytes))
            .map_err(|error| super::CodecError::Schema(error.to_string()))
    }
}

/// 保留真实序列，只拒绝 Serde 将位置数组当成具名结构的回退
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        object(deserializer).map(Self)
    }
}

fn object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct MapVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for MapVisitor<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter
                .write_str("a named-field protocol map, not a positional array")
        }

        fn visit_map<A: de::MapAccess<'de>>(
            self,
            map: A,
        ) -> Result<T, A::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
}

pub(crate) fn contract<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<composition_compat::Contract, D::Error> {
    contract::decode(deserializer)
}

pub(crate) fn optional_contract<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<composition_compat::Contract>, D::Error> {
    Option::<contract::ContractObject>::deserialize(deserializer)
        .map(|contract| contract.map(|value| value.0))
}
