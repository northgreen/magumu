//! 服务解析视图和逐调用元数据；域映射不可变，策略由共享锁实时读取
//!
//! 这里只合并调用策略，不推进组件生命周期；依赖身份仍由协调器决定
use crate::{BoxFuture, Effect, Key, RealmId, Result, key::ErasedKey};
use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, RwLock},
};

pub(crate) type Value = Arc<dyn Any + Send + Sync>;

/// 服务特有的元数据合并；默认值是单位元，合并必须满足结合律
pub trait Metadata: Clone + Default + Send + Sync + 'static {
    /// 将外层策略作为右操作数合并，不能修改任一输入
    fn merge(&self, outer: &Self) -> Self;
}
impl Metadata for () {
    fn merge(&self, _: &Self) -> Self {}
}

/// 可信服务操作；错误必须失败原子，成功副作用必须可独立释放
///
/// 内核只保证登记和排空回执，无法证明用户逆操作的正确性或交换性
pub trait Operation<S: Send + Sync + 'static>: Send + 'static {
    /// 受管调用返回的拥有型结果，不应携带可绕过记账的服务引用
    type Output: Send + Sync + 'static;
    /// 在调用时合并的服务策略类型
    type Metadata: Metadata;
    /// 使用本次借用的服务及已合并策略获取资源；成功返回值和释放回执
    ///
    /// 返回错误时不得遗留未登记副作用；调用者取消不取消已接受的操作
    fn execute(
        self,
        service: &S,
        metadata: Self::Metadata,
    ) -> BoxFuture<'_, Result<Effect<Self::Output>>>;
}

type Merge = fn(&Value, &Value) -> Value;
#[derive(Clone)]
pub(crate) struct Policy {
    pub value: Value,
    merge: Merge,
}
impl Policy {
    pub fn new<M: Metadata>(value: M) -> Self {
        Self {
            value: Arc::new(value),
            merge: |a, b| {
                // Type is checked at the public update boundary.
                Arc::new(
                    a.downcast_ref::<M>().expect("validated metadata").merge(
                        b.downcast_ref::<M>().expect("validated metadata"),
                    ),
                )
            },
        }
    }
    pub fn combine(&self, other: &Self) -> Result<Self> {
        if self.value.as_ref().type_id() != other.value.as_ref().type_id() {
            return Err(crate::Error::TypeMismatch("metadata"));
        }
        Ok(Self {
            value: std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || (self.merge)(&self.value, &other.value),
            ))
            .map_err(|_| crate::Error::TaskPanicked("metadata merge".into()))?,
            merge: self.merge,
        })
    }
}

struct ViewData {
    parent: Option<View>,
    realms: BTreeMap<ErasedKey, RealmId>,
    policies: RwLock<BTreeMap<ErasedKey, Policy>>,
    publication: Option<crate::Publication>,
}

/// 派生解析视图；域映射不可变，策略更新逐次调用生效且不重载使用者
#[derive(Clone)]
pub struct View(Arc<ViewData>);
impl Default for View {
    fn default() -> Self {
        Self::child(None, BTreeMap::new())
    }
}
impl View {
    /// 可信装配者为隔离候选建立附属目录发布屏障，子View继承同一屏障。
    pub fn stage_publication(&self, replaces: Vec<crate::BindingId>) -> Self {
        Self(Arc::new(ViewData {
            parent: Some(self.clone()),
            realms: BTreeMap::new(),
            policies: RwLock::new(BTreeMap::new()),
            publication: Some(crate::Publication::staged(replaces)),
        }))
    }
    /// 返回本层或祖先的发布屏障；没有候选批次时返回None
    pub fn publication(&self) -> Option<crate::Publication> {
        self.0
            .publication
            .clone()
            .or_else(|| self.0.parent.as_ref().and_then(Self::publication))
    }
    /// 为不透明服务键派生策略层；元数据类型冲突或合并panic转为错误
    pub fn intercept_service<M: Metadata>(
        &self,
        key: crate::ServiceKey,
        metadata: M,
    ) -> Result<Self> {
        let view = Self::child(Some(self.clone()), BTreeMap::new());
        view.update_service(key, metadata)?;
        Ok(view)
    }
    /// 更新当前层策略，不改变解析域；克隆视图共享更新，类型冲突不写入
    pub fn update_service<M: Metadata>(
        &self,
        key: crate::ServiceKey,
        metadata: M,
    ) -> Result<()> {
        let next = Policy::new(metadata);
        if let Some(inherited) = self.policy(key.0)? {
            inherited.combine(&next)?;
        }
        self.0
            .policies
            .write()
            .expect("policy lock poisoned")
            .insert(key.0, next);
        Ok(())
    }
    /// 仅将指定服务重映射到realm，其他映射和策略继承父层
    pub fn isolate_service(
        &self,
        key: crate::ServiceKey,
        realm: RealmId,
    ) -> Self {
        Self::child(Some(self.clone()), BTreeMap::from([(key.0, realm)]))
    }
    fn child(
        parent: Option<Self>,
        realms: BTreeMap<ErasedKey, RealmId>,
    ) -> Self {
        Self(Arc::new(ViewData {
            parent,
            realms,
            policies: RwLock::new(BTreeMap::new()),
            publication: None,
        }))
    }
    /// 为类型化服务派生隔离域，不修改父视图或转移状态
    pub fn isolate<S: Send + Sync + 'static>(
        &self,
        key: Key<S>,
        realm: RealmId,
    ) -> Self {
        Self::child(Some(self.clone()), BTreeMap::from([(key.erased(), realm)]))
    }
    /// 派生类型化策略层；错误语义与intercept_service相同
    pub fn intercept<S: Send + Sync + 'static, M: Metadata>(
        &self,
        key: Key<S>,
        metadata: M,
    ) -> Result<Self> {
        let view = Self::child(Some(self.clone()), BTreeMap::new());
        view.update_intercept(key, metadata)?;
        Ok(view)
    }
    /// 实时替换本层策略，类型或合并校验失败时保留原值
    pub fn update_intercept<S: Send + Sync + 'static, M: Metadata>(
        &self,
        key: Key<S>,
        metadata: M,
    ) -> Result<()> {
        let key = key.erased();
        let next = Policy::new(metadata);
        if let Some(inherited) = self.policy(key)? {
            inherited.combine(&next)?;
        }
        self.0
            .policies
            .write()
            .expect("policy lock poisoned")
            .insert(key, next);
        Ok(())
    }
    pub(crate) fn realm(&self, key: ErasedKey) -> RealmId {
        self.0.realms.get(&key).copied().unwrap_or_else(|| {
            self.0
                .parent
                .as_ref()
                .map(|p| p.realm(key))
                .unwrap_or_default()
        })
    }
    pub(crate) fn policy(&self, key: ErasedKey) -> Result<Option<Policy>> {
        let inherited = self
            .0
            .parent
            .as_ref()
            .map(|p| p.policy(key))
            .transpose()?
            .flatten();
        let own = self
            .0
            .policies
            .read()
            .expect("policy lock poisoned")
            .get(&key)
            .cloned();
        match (inherited, own) {
            (Some(a), Some(b)) => Ok(Some(a.combine(&b)?)),
            (a, b) => Ok(a.or(b)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Slot(pub ErasedKey, pub RealmId);
