use crate::{BoxFuture, Context, Key, Metadata, Result, Step, coeffect::Policy, key::ErasedKey};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Immutable interface of a component instance.
#[derive(Clone, Default)]
pub struct ComponentSpec {
    pub(crate) inject: BTreeMap<ErasedKey, Option<Policy>>,
    pub(crate) provide: BTreeSet<ErasedKey>,
}
impl ComponentSpec {
    pub fn inject_service(mut self, key: crate::ServiceKey) -> Self {
        self.inject.insert(key.0, None);
        self
    }
    pub fn provide_service(mut self, key: crate::ServiceKey) -> Self {
        self.provide.insert(key.0);
        self
    }
    pub fn new() -> Self {
        Self::default()
    }
    pub fn inject<S: Send + Sync + 'static>(mut self, key: Key<S>) -> Self {
        self.inject.insert(key.erased(), None);
        self
    }
    pub fn inject_with<S: Send + Sync + 'static, M: Metadata>(
        mut self,
        key: Key<S>,
        metadata: M,
    ) -> Self {
        self.inject
            .insert(key.erased(), Some(Policy::new(metadata)));
        self
    }
    pub fn provide<S: Send + Sync + 'static>(mut self, key: Key<S>) -> Self {
        self.provide.insert(key.erased());
        self
    }
}

/// Each next call is an inertial step. Errors must leave no untracked effects.
pub trait Activation: Send + 'static {
    fn next(&mut self, context: Context) -> BoxFuture<'_, Result<Step>>;
}

/// Reusable definition. Bind configuration by capturing it in the factory.
#[derive(Clone)]
pub struct Component {
    pub(crate) name: String,
    pub(crate) spec: ComponentSpec,
    pub(crate) factory: Arc<dyn Fn() -> Box<dyn Activation> + Send + Sync>,
}
impl Component {
    pub fn new<F, A>(name: impl Into<String>, spec: ComponentSpec, factory: F) -> Self
    where
        F: Fn() -> A + Send + Sync + 'static,
        A: Activation,
    {
        Self {
            name: name.into(),
            spec,
            factory: Arc::new(move || Box::new(factory())),
        }
    }
}
