use std::{any::TypeId, marker::PhantomData};

/// Typed, namespaced service key. Type identity is local to this executable.
pub struct Key<S: Send + Sync + 'static> {
    name: &'static str,
    marker: PhantomData<fn() -> S>,
}
impl<S: Send + Sync + 'static> Key<S> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            marker: PhantomData,
        }
    }
    pub(crate) fn erased(self) -> ErasedKey {
        ErasedKey {
            name: self.name,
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
    pub ty: TypeId,
}
