//! 可移植签名的传递证明；本地专用解码类型不能绕过边界。
use crate::{
    ComponentValue,
    portable::{Callback, PortableExport, ServiceRef},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::BuildHasher,
    rc::Rc,
    sync::Arc,
};

/// 内置与独立模块均能解码的值类型。
///
/// DTO 应同时派生 `ComponentValue` 和 `PortableValue`，派生会检查每个字段。
/// 手写实现承担同样责任：不能包含仅本地可解码的 Endpoint、ObjectRef。
/// 已知能力使用 Callback / ServiceRef。Value 保留显式 Dynamic 协议，
/// 能力仍由实际后端编码，不能假定其内容可解码成本地句柄。
/// 此证明不改变名义身份、完整契约指纹和运行时值校验。
pub trait PortableValue: ComponentValue {
    /// 派生实现的字段类型检查入口；方法体由编译器检查，无需运行。
    #[doc(hidden)]
    fn __check_portable_fields() {}
}

macro_rules! scalars {
    ($($ty:ty),* $(,)?) => { $(impl PortableValue for $ty {})* };
}
scalars!(
    (),
    bool,
    String,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    isize,
    usize,
    f32,
    f64,
    crate::Data,
    crate::Bytes,
    Callback,
    crate::Value,
);
// 这些内核协议 DTO 的转换只包含数据描述与递归 Value，不解码本地句柄。
scalars!(
    crate::Contract,
    crate::InterfaceId,
    crate::Shape,
    crate::Method,
    crate::assembly::AssemblyDefinition,
    crate::assembly::AssemblyFactory,
    crate::assembly::AssemblyInstance,
    crate::language::Limits,
    crate::Presence,
    crate::Requirement<String>,
    crate::Requirement<crate::Contract>,
);
impl<T: PortableExport> PortableValue for ServiceRef<T> {}
impl<T: PortableValue> PortableValue for Vec<T> {}
impl<T: PortableValue> PortableValue for Option<T> {}
impl<T: PortableValue> PortableValue for Box<T> {}
impl PortableValue for Box<str> {}
impl<T: PortableValue, const N: usize> PortableValue for [T; N] {}
impl<T: PortableValue + Clone> PortableValue for Rc<T> {}
impl<T: PortableValue + Clone> PortableValue for Arc<T> {}
impl<T: PortableValue + Ord> PortableValue for BTreeSet<T> {}
impl<T: PortableValue> PortableValue for BTreeMap<String, T> {}
impl<T, S> PortableValue for HashMap<String, T, S>
where
    T: PortableValue,
    S: BuildHasher + Default,
{
}
impl<A: PortableValue, B: PortableValue> PortableValue for (A, B) {}
impl<T, E> PortableValue for std::result::Result<T, E>
where
    T: PortableValue,
    E: PortableValue,
{
}
