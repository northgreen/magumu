//! 服务键身份：原生类型身份仅在本进程有效，动态名称由兼容目录拥有
use std::{any::TypeId, marker::PhantomData};

/// 保留原生类型身份的公开服务引用；仅可用于受管依赖与操作
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ServiceKey(pub(crate) ErasedKey);

/// 类型化服务键；相同静态名称和服务类型指向同一原生槽
pub struct Key<S: Send + Sync + 'static> {
    name: &'static str,
    identity: u64,
    marker: PhantomData<fn() -> S>,
}
impl<S: Send + Sync + 'static> Key<S> {
    /// 擦除Rust参数类型但保留槽身份，供声明与适配器复用
    pub fn service(self) -> ServiceKey {
        ServiceKey(self.erased())
    }
    /// 使用静态名称建立确定的原生键，不分配独立动态身份
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            identity: 0,
            marker: PhantomData,
        }
    }
    /// 在静态诊断标签下分配独立动态身份，不泄漏运行时名称为静态字符串
    pub fn unique(label: &'static str) -> Self {
        Self {
            name: label,
            identity: crate::id::fresh(),
            marker: PhantomData,
        }
    }
    pub(crate) fn erased(self) -> ErasedKey {
        ErasedKey {
            name: self.name,
            identity: self.identity,
            ty: TypeId::of::<S>(),
        }
    }
}
impl<S: Send + Sync + 'static> Copy for Key<S> {}
impl<S: Send + Sync + 'static> Clone for Key<S> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ErasedKey {
    pub name: &'static str,
    pub identity: u64,
    pub ty: TypeId,
}
