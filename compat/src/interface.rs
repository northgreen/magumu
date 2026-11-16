use crate::{Effect, Endpoint, Error, LocalExecutor, Result, Value, core_error};
use composition_core::{
    Activation, BoxFuture, Component, ComponentSpec, Context, Key, Operation, Step,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, RwLock},
};

#[derive(Clone)]
struct Service(Endpoint);
#[derive(Clone, Default)]
pub struct Interfaces(Arc<RwLock<BTreeMap<String, Key<Service>>>>);
impl Interfaces {
    /// Register a versioned interface identity, e.g. "demo.events/v1".
    pub fn declare(&self, name: &str) -> Result<()> {
        if name.trim().is_empty() || !name.contains('/') {
            return Err(Error::InvalidDefinition(
                "interface must include a version path".into(),
            ));
        }
        let mut keys = self.0.write().expect("interface lock");
        if keys.contains_key(name) {
            return Err(Error::Duplicate(name.into()));
        }
        keys.insert(name.into(), Key::unique("compat.interface"));
        Ok(())
    }
    fn key(&self, name: &str) -> Result<Key<Service>> {
        self.0
            .read()
            .expect("interface lock")
            .get(name)
            .copied()
            .ok_or_else(|| Error::UnknownInterface(name.into()))
    }
}

/// Owned language-neutral contract. Source and backend are implementation
/// details; every activation gets a fresh language object from its factory.
#[derive(Clone, Debug)]
pub struct Definition {
    pub name: String,
    pub backend: String,
    pub source: String,
    pub inject: Vec<String>,
    pub provide: Vec<String>,
}
impl Definition {
    fn spec(&self, interfaces: &Interfaces) -> Result<ComponentSpec> {
        if self.name.trim().is_empty() || self.backend.trim().is_empty() {
            return Err(Error::InvalidDefinition(
                "empty component name/backend".into(),
            ));
        }
        let mut spec = ComponentSpec::new();
        for (names, provision) in [(&self.inject, false), (&self.provide, true)] {
            let mut seen = BTreeSet::new();
            for name in names {
                if !seen.insert(name) {
                    return Err(Error::Duplicate(name.clone()));
                }
                let key = interfaces.key(name)?;
                spec = if provision {
                    spec.provide(key)
                } else {
                    spec.inject(key)
                };
            }
        }
        Ok(spec)
    }
}
/// A backend loads a factory endpoint. Calling that endpoint instantiates and
/// activates a fresh component; returned undo owns its language resources.
pub trait Backend {
    fn load(&self, executor: &LocalExecutor, definition: &Definition) -> Result<Endpoint>;
}

#[derive(Clone)]
pub struct GuestContext {
    pub(crate) core: Context,
    interfaces: Interfaces,
}
impl GuestContext {
    pub fn new(core: Context, interfaces: Interfaces) -> Self {
        Self { core, interfaces }
    }
    pub(crate) fn cleanup(&self, core: Context) -> Self {
        Self::new(core, self.interfaces.clone())
    }
    pub fn identity(&self) -> composition_core::BindingId {
        self.core.identity()
    }
    pub async fn validate_installed(&self) -> Result<()> {
        self.core.validate_installed().await.map_err(Error::from)
    }
    pub async fn pin_installed(&self) -> Result<composition_core::CallLease> {
        self.core.pin_installed().await.map_err(Error::from)
    }
    pub async fn call(&self, interface: &str, value: Value) -> Result<Value> {
        let key = self.interfaces.key(interface)?;
        self.core
            .call(
                key,
                Invoke {
                    context: self.clone(),
                    value,
                },
            )
            .await
            .map_err(Error::from)?
    }
    pub async fn provide(&self, interface: &str, endpoint: Endpoint) -> Result<()> {
        self.core
            .provide(self.interfaces.key(interface)?, Service(endpoint))
            .await
            .map_err(Error::from)
    }
    /// Invoke a callback under this component's resource accounting.
    pub async fn invoke(&self, endpoint: Endpoint, value: Value) -> Result<Value> {
        let context = self.clone();
        self.core
            .effect("compat endpoint", move || async move {
                endpoint.call(context, value).await.map_err(core_error)
            })
            .await
            .map_err(Error::from)?
    }
}
struct Invoke {
    context: GuestContext,
    value: Value,
}
impl Operation<Service> for Invoke {
    type Output = Result<Value>;
    type Metadata = ();
    fn execute(
        self,
        service: &Service,
        _: (),
    ) -> BoxFuture<'_, composition_core::Result<composition_core::Effect<Result<Value>>>> {
        let endpoint = service.0.clone();
        Box::pin(async move {
            endpoint
                .call(self.context, self.value)
                .await
                .map_err(core_error)
        })
    }
}

/// Loader and backends are thread-bound. Register definitions at any time
/// without restarting or recompiling the host.
pub struct Loader {
    executor: LocalExecutor,
    interfaces: Interfaces,
    backends: BTreeMap<String, Rc<dyn Backend>>,
}
impl Loader {
    pub fn new(executor: LocalExecutor, interfaces: Interfaces) -> Self {
        Self {
            executor,
            interfaces,
            backends: BTreeMap::new(),
        }
    }
    pub fn backend(&mut self, name: &str, backend: impl Backend + 'static) -> Result<()> {
        if self.backends.contains_key(name) {
            return Err(Error::Duplicate(name.into()));
        }
        self.backends.insert(name.into(), Rc::new(backend));
        Ok(())
    }
    pub fn load(&self, definition: Definition) -> Result<Component> {
        let spec = definition.spec(&self.interfaces)?;
        let backend = self
            .backends
            .get(&definition.backend)
            .ok_or_else(|| Error::UnknownBackend(definition.backend.clone()))?;
        let endpoint = backend.load(&self.executor, &definition)?;
        Ok(self.component(&definition.name, spec, endpoint))
    }
    /// Register a native local factory, using the same contract as scripts.
    pub fn native<F>(&self, definition: Definition, factory: F) -> Result<Component>
    where
        F: Fn(GuestContext, Value) -> crate::LocalFuture<Result<Effect>> + 'static,
    {
        let spec = definition.spec(&self.interfaces)?;
        Ok(self.component(&definition.name, spec, self.executor.endpoint(factory)?))
    }
    fn component(&self, name: &str, spec: ComponentSpec, factory: Endpoint) -> Component {
        let interfaces = self.interfaces.clone();
        Component::new(name, spec, move || ForeignActivation {
            factory: factory.clone(),
            interfaces: interfaces.clone(),
        })
    }
}
struct ForeignActivation {
    factory: Endpoint,
    interfaces: Interfaces,
}
impl Activation for ForeignActivation {
    fn next(&mut self, context: Context) -> BoxFuture<'_, composition_core::Result<Step>> {
        let endpoint = self.factory.clone();
        let interfaces = self.interfaces.clone();
        Box::pin(async move {
            let guest = GuestContext::new(context, interfaces);
            guest
                .invoke(endpoint, Value::Null)
                .await
                .map_err(core_error)?;
            Ok(Step::done())
        })
    }
}
