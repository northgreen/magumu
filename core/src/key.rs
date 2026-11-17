use std::{any::TypeId, marker::PhantomData};

/// 保留原生类型身份的公开服务引用；仅可用于受管依赖与操作
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ServiceKey(pub(crate) ErasedKey);

/// Typed, namespaced service key. Type identity is local to this executable.
pub struct Key<S: Send + Sync + 'static> {
    name: &'static str,
    identity: u64,
    marker: PhantomData<fn() -> S>,
}
impl<S: Send + Sync + 'static> Key<S> {
    pub fn service(self) -> ServiceKey {
        ServiceKey(self.erased())
    }
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            identity: 0,
            marker: PhantomData,
        }
    }
    /// Allocate a reclaimable registry slot without leaking runtime names into
    /// static memory. A compatibility registry maps owned interface names here.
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
