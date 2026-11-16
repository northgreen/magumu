use std::sync::atomic::{AtomicU64, Ordering};

// Names are process-unique opaque identities, never addresses or reusable slots.
static NEXT: AtomicU64 = AtomicU64::new(1);
pub(crate) fn fresh() -> u64 {
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("composition identity space exhausted")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FiberId(pub(crate) u64);
impl FiberId {
    pub(crate) fn fresh() -> Self {
        Self(fresh())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RealmId(u64);
impl RealmId {
    /// Allocate an independent realm. Default denotes the shared realm.
    pub fn new() -> Self {
        Self(fresh())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BindingId {
    pub fiber: FiberId,
    pub epoch: u64,
}
