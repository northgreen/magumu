use crate::{BoxFuture, Effect, Key, RealmId, Result, key::ErasedKey};
use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, RwLock},
};

pub(crate) type Value = Arc<dyn Any + Send + Sync>;

/// Service-specific associative merge; the outer policy is the right operand.
/// Implementations must satisfy identity and associativity laws.
pub trait Metadata: Clone + Default + Send + Sync + 'static {
    fn merge(&self, outer: &Self) -> Self;
}
impl Metadata for () {
    fn merge(&self, _: &Self) -> Self {}
}

/// Trusted service adapter. Operations must be failure-atomic and independently
/// reversible across consumers. The runtime cannot prove these semantic laws.
pub trait Operation<S: Send + Sync + 'static>: Send + 'static {
    type Output: Send + Sync + 'static;
    type Metadata: Metadata;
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
                    a.downcast_ref::<M>()
                        .expect("validated metadata")
                        .merge(b.downcast_ref::<M>().expect("validated metadata")),
                )
            },
        }
    }
    pub fn combine(&self, other: &Self) -> Result<Self> {
        if self.value.as_ref().type_id() != other.value.as_ref().type_id() {
            return Err(crate::Error::TypeMismatch("metadata"));
        }
        Ok(Self {
            value: std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.merge)(&self.value, &other.value)
            }))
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

/// Derived resolution view. Realm mappings are immutable; policy updates are
/// read on each invocation and do not perturb lifecycle dependency identities.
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
    pub fn publication(&self) -> Option<crate::Publication> {
        self.0
            .publication
            .clone()
            .or_else(|| self.0.parent.as_ref().and_then(Self::publication))
    }
    pub fn intercept_service<M: Metadata>(
        &self,
        key: crate::ServiceKey,
        metadata: M,
    ) -> Result<Self> {
        let view = Self::child(Some(self.clone()), BTreeMap::new());
        view.update_service(key, metadata)?;
        Ok(view)
    }
    pub fn update_service<M: Metadata>(&self, key: crate::ServiceKey, metadata: M) -> Result<()> {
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
    pub fn isolate_service(&self, key: crate::ServiceKey, realm: RealmId) -> Self {
        Self::child(Some(self.clone()), BTreeMap::from([(key.0, realm)]))
    }
    fn child(parent: Option<Self>, realms: BTreeMap<ErasedKey, RealmId>) -> Self {
        Self(Arc::new(ViewData {
            parent,
            realms,
            policies: RwLock::new(BTreeMap::new()),
            publication: None,
        }))
    }
    pub fn isolate<S: Send + Sync + 'static>(&self, key: Key<S>, realm: RealmId) -> Self {
        Self::child(Some(self.clone()), BTreeMap::from([(key.erased(), realm)]))
    }
    pub fn intercept<S: Send + Sync + 'static, M: Metadata>(
        &self,
        key: Key<S>,
        metadata: M,
    ) -> Result<Self> {
        let view = Self::child(Some(self.clone()), BTreeMap::new());
        view.update_intercept(key, metadata)?;
        Ok(view)
    }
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
