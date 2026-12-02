//! ABI 消息和值的唯一数据定义，能力 ID 由每个实例的宿主/模块表解释
//!
//! 字段必须显式存在，反序列化走 codec 的严格 map-only 读取器；Bytes 只允许
//! MessagePack bin。这里不解析能力 ID，也不延长动态库租约
use composition_compat::Contract;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(deny_unknown_fields)]
/// 实例内能力引用；数字本身不授予权限，必须在对应委托表中解析
pub struct Capability {
    /// 对应 Host 或 Guest 表中的目标；Guest 的 0 是根对象
    pub id: u64,
    /// 对象携带完整契约；回调显式为 None，不能省略该字段
    pub contract: Option<Contract>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
/// 稳定协议值；保留有符号/无符号整数、名义类型和能力方向
pub enum Wire {
    /// 显式空值
    #[serde(rename = "Null")]
    Null,
    /// 布尔值
    #[serde(rename = "Bool")]
    Bool(bool),
    /// 完整 i64，不经浮点转换
    #[serde(rename = "Integer")]
    Integer(i64),
    /// 完整 u64，不经浮点转换
    #[serde(rename = "Unsigned")]
    Unsigned(u64),
    /// 有限双精度浮点；codec 拒绝 NaN/无穷
    #[serde(rename = "Float")]
    Float(f64),
    /// UTF-8 文本
    #[serde(rename = "String")]
    String(String),
    /// MessagePack bin，不接受字符串或整数数组替代
    #[serde(rename = "Bytes")]
    Bytes(#[serde(with = "binary")] Vec<u8>),
    /// 顺序列表；空列表不折叠为空值
    #[serde(rename = "List")]
    List(Vec<Wire>),
    /// 字符串键映射；codec 拒绝重复键
    #[serde(rename = "Map")]
    Map(BTreeMap<String, Wire>),
    /// 保留名义身份的具名记录
    #[serde(rename = "Record")]
    Record {
        /// 契约声明的类型名
        type_name: String,
        /// 记录字段，类型及完整性由目标契约校验
        fields: BTreeMap<String, Wire>,
    },
    /// 保留名义身份与分支名的变体
    #[serde(rename = "Variant")]
    Variant {
        /// 契约声明的类型名
        type_name: String,
        /// 选中的分支
        case: String,
        /// 该分支的载荷
        value: Box<Wire>,
    },
    /// 宿主委托给模块的能力，仅能解析所属实例内的有效 ID
    #[serde(rename = "Host")]
    Host(Capability),
    /// 模块发布给宿主的能力，宿主解析后建立 GuestLease
    #[serde(rename = "Guest")]
    Guest(Capability),
}
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "operation", deny_unknown_fields)]
pub(crate) enum Request {
    #[serde(rename = "Describe")]
    Describe {},
    #[serde(rename = "Start")]
    Start {
        request: u64,
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    #[serde(rename = "Poll")]
    Poll { request: u64 },
    #[serde(rename = "Resume")]
    Resume {
        request: u64,
        result: std::result::Result<Wire, String>,
    },
    #[serde(rename = "Undo")]
    Undo { request: u64, receipt: u64 },
    #[serde(rename = "Release")]
    Release { target: u64 },
}
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "state", deny_unknown_fields)]
pub(crate) enum Response {
    #[serde(rename = "Description")]
    Description {
        #[serde(deserialize_with = "crate::codec::strict::contract")]
        contract: Contract,
    },
    #[serde(rename = "Pending")]
    Pending {},
    #[serde(rename = "HostCall")]
    HostCall {
        target: u64,
        method: String,
        arguments: Vec<Wire>,
    },
    #[serde(rename = "Complete")]
    Complete {
        result: std::result::Result<Wire, String>,
        #[serde(deserialize_with = "required_option")]
        receipt: Option<u64>,
    },
    #[serde(rename = "Released")]
    Released {},
}

// Serde 默认把缺少的 Option 字段当成 None。能力描述和回执必须显式出现，
// 即使值是 nil，也不能让损坏封包静默抹去协议字段
pub(crate) fn required_option<'de, D, T>(
    deserializer: D,
) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

// ABI 字节只接受 bin，不能接受字符串或整数数组，保证编码形式唯一
pub(crate) mod binary {
    use serde::{
        Deserializer, Serializer,
        de::{self, Visitor},
    };
    use std::fmt;

    pub(crate) fn serialize<S: Serializer>(
        bytes: &[u8],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serde_bytes::serialize(bytes, serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        // 人类可读分支只供独立 JSON 基准使用；ABI 始终使用二进制反序列化器
        if deserializer.is_human_readable() {
            return <serde_bytes::ByteBuf as serde::Deserialize>::deserialize(
                deserializer,
            )
            .map(serde_bytes::ByteBuf::into_vec);
        }
        struct Binary;
        impl<'de> Visitor<'de> for Binary {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("MessagePack bin")
            }
            fn visit_bytes<E: de::Error>(
                self,
                bytes: &[u8],
            ) -> Result<Vec<u8>, E> {
                Ok(bytes.to_vec())
            }
            fn visit_byte_buf<E: de::Error>(
                self,
                bytes: Vec<u8>,
            ) -> Result<Vec<u8>, E> {
                Ok(bytes)
            }
        }
        deserializer.deserialize_byte_buf(Binary)
    }
}
