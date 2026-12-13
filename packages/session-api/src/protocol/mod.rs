//! Agent v2 组件协议：固定字段直接派生，开放 JSON 仅在业务边缘显式转 Data
//!
//! ProtocolField 只负责已有业务表示到 wire 字段的有所有权映射，不使用 serde 中转。
//! 业务类型保留磁盘 JSON/内部 API；独立 DTO 才定义跨语言 Shape，避免
//! serde 重命名、默认字段或路径字符串化改变名义协议。字段清单是唯一映射表。
//!
//! 每条声明生成三层：私有模块中的具名 Dto（派生严格 ComponentValue）、
//! 业务类型的 ComponentValue 委托（逐字段调用 ProtocolField）、以及
//! identity_field（让该业务类型可以嵌套，真正编码仍走它的 ComponentValue）。
//! Dto 解码先拒绝错误身份/分支/字段/值类型，字段转换再拒绝重复 map 键、
//! 外平台路径或不可表示的 Data；不调用业务 validate，也不补默认字段。
//!
//! 此处返回的 composition_compat::Result 表示桥接/编码失败；组件方法中的
//! 内层 crate::Result 则是成功传输的业务结果。agent.error/v12 是后者的
//! 具名枚举，不能把它转成外层错误，否则会丢失 Conflict 等可检查字段。
use crate::*;
use composition_compat::{ComponentValue, Data, PortableValue};
use std::{collections::BTreeMap, path::PathBuf};

mod external;
mod fields;
mod records;
use external::{external_struct, external_units};
#[cfg(test)]
mod ownership_tests;
mod variants;
pub use fields::PathValue;
use fields::ProtocolField;

/// 固定记录的独立 wire DTO；关联类型让开放 JSON 字段明确成为 Data。
macro_rules! wire_struct {
    ($(#[$proof:meta])* $module:ident, $domain:ident, $name:literal,
     {$($field:ident: $ty:ty),* $(,)?}) => {
        wire_struct!($(#[$proof])* $module, $domain, $name, version = 1,
            {$($field: $ty),*});
    };
    ($(#[$proof:meta])* $module:ident, $domain:ident, $name:literal,
     version = $version:literal,
     {$($field:ident: $ty:ty),* $(,)?}) => {
        mod $module {
            use super::*;
            #[derive(ComponentValue, PortableValue)]
            $(#[$proof])*
            #[component_value(name = $name, version = $version)]
            pub(super) struct Dto {
                $(pub(super) $field: <$ty as ProtocolField>::Wire,)*
            }
        }
        impl ComponentValue for $domain {
            fn shape(types: &mut BTreeMap<String, composition_compat::Shape>)
                -> composition_compat::Shape {
                $module::Dto::shape(types)
            }
            fn into_value(self) -> composition_compat::Result<composition_compat::Value> {
                $module::Dto {
                    $($field: ProtocolField::to_wire(self.$field)?,)*
                }.into_value()
            }
            fn from_value(value: composition_compat::Value)
                -> composition_compat::Result<Self> {
                let dto = $module::Dto::from_value(value)?;
                Ok(Self { $($field: ProtocolField::from_wire(dto.$field)?,)* })
            }
        }
        identity_field!($domain);
        impl PortableValue for $domain {
            fn __check_portable_fields() {
                fn check<T: PortableValue>() {}
                check::<$module::Dto>();
            }
        }
    };
}
/// 分组声明三种枚举分支，生成严格的名义分支和完整字段，不解析文本标签。
macro_rules! wire_enum {
    ($(#[$proof:meta])* $module:ident, $domain:ident, $name:literal,
     units [$($unit:ident),* $(,)?],
     tuples [$($tuple:ident($tuple_field:ident: $ty:ty)),* $(,)?],
     records [$($record:ident {$($field:ident: $field_ty:ty),* $(,)?}),* $(,
         )?]) => {
        wire_enum!($(#[$proof])* $module, $domain, $name, version = 1,
            units [$($unit),*],
            tuples [$($tuple($tuple_field: $ty)),*],
            records [$($record {$($field: $field_ty),*}),*]);
    };
    ($(#[$proof:meta])* $module:ident, $domain:ident, $name:literal,
     version = $version:literal,
     units [$($unit:ident),* $(,)?],
     tuples [$($tuple:ident($tuple_field:ident: $ty:ty)),* $(,)?],
     records [$($record:ident {$($field:ident: $field_ty:ty),* $(,)?}),* $(,
         )?]) => {
        mod $module {
            use super::*;
            #[derive(ComponentValue, PortableValue)]
            $(#[$proof])*
            #[component_value(name = $name, version = $version)]
            pub(super) enum Dto {
                $($unit,)*
                $($tuple { $tuple_field: <$ty as ProtocolField>::Wire },)*
                $($record { $($field: <$field_ty as ProtocolField>::Wire,)* },)*
            }
        }
        impl ComponentValue for $domain {
            fn shape(types: &mut BTreeMap<String, composition_compat::Shape>)
                -> composition_compat::Shape {
                $module::Dto::shape(types)
            }
            fn into_value(self) -> composition_compat::Result<composition_compat::Value> {
                let dto = match self {
                    $(Self::$unit => $module::Dto::$unit,)*
                    $(Self::$tuple(value) => $module::Dto::$tuple {
                        $tuple_field: ProtocolField::to_wire(value)?,
                    },)*
                    $(Self::$record { $($field,)* } => $module::Dto::$record {
                        $($field: ProtocolField::to_wire($field)?,)*
                    },)*
                };
                dto.into_value()
            }
            fn from_value(value: composition_compat::Value)
                -> composition_compat::Result<Self> {
                Ok(match $module::Dto::from_value(value)? {
                    $($module::Dto::$unit => Self::$unit,)*
                    $($module::Dto::$tuple { $tuple_field } => {
                        Self::$tuple(ProtocolField::from_wire($tuple_field)?)
                    },)*
                    $($module::Dto::$record { $($field,)* } => Self::$record {
                        $($field: ProtocolField::from_wire($field)?,)*
                    },)*
                })
            }
        }
        identity_field!($domain);
        impl PortableValue for $domain {
            fn __check_portable_fields() {
                fn check<T: PortableValue>() {}
                check::<$module::Dto>();
            }
        }
    };
}
macro_rules! identity_field {
    ($($ty:ty),* $(,)?) => {$(
        impl ProtocolField for $ty {
            type Wire = Self;
            fn to_wire(self) -> composition_compat::Result<Self> {
                Ok(self)
            }
            fn from_wire(value: Self) -> composition_compat::Result<Self> {
                Ok(value)
            }
        }
    )*};
}
pub(crate) use {identity_field, wire_enum, wire_struct};
identity_field!(RecoveryState);

/// 工具/API 的原始 JSON 业务值进入数据协议；能力和二进制不会伪装成 JSON。
pub fn data(value: serde_json::Value) -> composition_compat::Result<Data> {
    Data::from_json(value)
}
/// 在显式业务 JSON 边缘将 Data 转为 JSON；不可表示值返回桥接错误
pub fn json(value: Data) -> composition_compat::Result<serde_json::Value> {
    value.into_json()
}

/// 固定的工具展示协议。
pub mod tool_presenter_v2;
