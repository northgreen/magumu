//! 不透明实例、隔离域与激活代次身份；身份值不代表服务访问权限
use std::sync::atomic::{AtomicU64, Ordering};

// Names are process-unique opaque identities, never addresses or reusable slots.
static NEXT: AtomicU64 = AtomicU64::new(1);
pub(crate) fn fresh() -> u64 {
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        n.checked_add(1)
    })
    .expect("composition identity space exhausted")
}

/// 实例注册身份；移除后不复用
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FiberId(pub(crate) u64);
impl FiberId {
    pub(crate) fn fresh() -> Self {
        Self(fresh())
    }
}

/// 服务解析隔离域；默认值表示共享域
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RealmId(u64);
impl RealmId {
    /// 分配独立解析域，不复制服务或迁移状态
    pub fn new() -> Self {
        Self(fresh())
    }
}

/// Runtime内的激活代次标识；跨Runtime比较还须核对宿主实例
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BindingId {
    /// 所属组件实例
    pub fiber: FiberId,
    /// 该实例本次激活的单调代次
    pub epoch: u64,
}
