//! 拥有型协议值；数据与显式能力共存，能力保留原owner及撤销链
use crate::{Endpoint, Error, Result};
mod map;
pub use map::ValueMap;

/// 跨语言拥有型值；句柄引用本地实现，不传裸地址或解释器对象
#[derive(Clone, Debug)]
pub enum Value {
    /// 空值
    Null,
    /// 布尔值
    Bool(bool),
    /// 有符号64位整数
    Integer(i64),
    /// 无符号64位整数
    Unsigned(u64),
    /// 浮点值，协议校验拒绝非有限数
    Float(f64),
    /// UTF-8文本
    String(String),
    /// 原始字节，不隐式编码
    Bytes(Vec<u8>),
    /// 有序列表，也承载元组
    List(Vec<Value>),
    /// 按键排序的结构映射
    Map(ValueMap),
    /// 显式委托的本地回调能力
    Handle(Endpoint),
    /// 带名义类型身份的记录，不能降级为普通Map绕过校验
    Record {
        /// 契约types中的稳定名称
        type_name: String,
        /// 必须精确匹配的字段集合
        fields: ValueMap,
    },
    /// 带名义身份的和类型分支
    Variant {
        /// 和类型名称
        type_name: String,
        /// 分支的wire名称
        case: String,
        /// 此分支的负载
        value: Box<Value>,
    },
    /// 自描述对象能力，不是实现的裸引用
    Object(crate::Object),
    /// 模块内部的实例能力；宿主值边界拒绝未解码的外部标识
    Transport(crate::portable::TransportCapability),
}
impl Value {
    /// 返回值里的可调用能力继承签发租约，转交第三方也不能越过撤销
    pub(crate) fn with_grants(self, grants: &[crate::CapabilityGrant]) -> Self {
        if grants.is_empty() {
            return self;
        }
        match self {
            Self::Object(object) => {
                Self::Object(object.with_grants(grants.to_vec()))
            }
            Self::Handle(endpoint) => {
                Self::Handle(endpoint.with_grants(grants.to_vec()))
            }
            Self::List(values) => Self::List(
                values
                    .into_iter()
                    .map(|value| value.with_grants(grants))
                    .collect(),
            ),
            Self::Map(fields) => Self::Map(
                fields
                    .into_iter()
                    .map(|(name, value)| (name, value.with_grants(grants)))
                    .collect(),
            ),
            Self::Record { type_name, fields } => Self::Record {
                type_name,
                fields: fields
                    .into_iter()
                    .map(|(name, value)| (name, value.with_grants(grants)))
                    .collect(),
            },
            Self::Variant {
                type_name,
                case,
                value,
            } => Self::Variant {
                type_name,
                case,
                value: Box::new(value.with_grants(grants)),
            },
            value => value,
        }
    }
    /// 借用字符串分支，否则返回ValueType，不做隐式格式转换
    pub fn string(&self) -> Result<&str> {
        match self {
            Self::String(v) => Ok(v),
            _ => Err(Error::ValueType("string")),
        }
    }
    /// 借用回调分支，否则返回ValueType，不解析对象为回调
    pub fn handle(&self) -> Result<&Endpoint> {
        match self {
            Self::Handle(v) => Ok(v),
            _ => Err(Error::ValueType("handle")),
        }
    }
}
