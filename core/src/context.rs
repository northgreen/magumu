use crate::{
    BindingId, Component, Effect, Error, FiberId, Key, Operation, Result, View,
    coeffect::{Policy, Value},
    runtime::{Runtime, protocol::Command},
};
use std::{any::Any, future::Future, sync::Arc};

/// An epoch-bound capability. Clones do not extend an activation's lifetime.
#[derive(Clone)]
pub struct Context {
    pub(crate) runtime: Runtime,
    pub(crate) who: BindingId,
    pub(crate) view: View,
    pub(crate) cleanup: bool,
}
/// An in-flight exported call pins its owner's episode through completion.
pub struct CallLease {
    pub(crate) runtime: Runtime,
    pub(crate) who: BindingId,
}
impl Drop for CallLease {
    fn drop(&mut self) {
        let _ = self.runtime.tx.send(Command::Unpin(self.who));
    }
}
impl Context {
    pub fn identity(&self) -> BindingId {
        self.who
    }
    pub fn view(&self) -> View {
        self.view.clone()
    }
    /// Validate an exported callable's owner without re-resolving dependencies.
    /// Old providers remain installed during consumer cleanup, but an endpoint
    /// from a completed or replaced activation must not run again.
    pub async fn validate_installed(&self) -> Result<()> {
        let snapshot = self.runtime.status().await?;
        let valid = snapshot.get(self.who.fiber).is_some_and(|f| {
            f.epoch == self.who.epoch
                && matches!(
                    f.state,
                    crate::FiberState::Loading
                        | crate::FiberState::Active
                        | crate::FiberState::Unloading
                )
        });
        if valid {
            Ok(())
        } else {
            Err(crate::Error::StaleActivation)
        }
    }
    pub async fn pin_installed(&self) -> Result<CallLease> {
        self.runtime
            .request(|reply| Command::Pin(self.who, reply))
            .await
    }

    pub async fn provide<S: Send + Sync + 'static>(&self, key: Key<S>, service: S) -> Result<()> {
        self.runtime
            .request(|reply| Command::Provide(self.who, key.erased(), Arc::new(service), reply))
            .await
    }

    /// Child ownership is itself tracked. Its inverse requests retirement;
    /// dependency edges, not the ownership tree, govern resource drain order.
    pub async fn spawn(&self, component: Component, view: View) -> Result<FiberId> {
        self.runtime
            .request(|reply| Command::Insert {
                component,
                parent: Some(self.who),
                view,
                reply,
            })
            .await
    }

    pub async fn call<S, O>(&self, key: Key<S>, operation: O) -> Result<O::Output>
    where
        S: Send + Sync + 'static,
        O: Operation<S>,
    {
        let invoke = Box::new(
            move |value: Value,
                  policy: Option<Policy>|
                  -> crate::BoxFuture<'static, Result<Effect<Value>>> {
                Box::pin(async move {
                    let service = value
                        .downcast_ref::<S>()
                        .ok_or(Error::TypeMismatch(key.erased().name))?;
                    let metadata = policy
                        .map(|p| {
                            p.value
                                .downcast_ref::<O::Metadata>()
                                .cloned()
                                .ok_or(Error::TypeMismatch(key.erased().name))
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let effect = operation.execute(service, metadata).await?;
                    Ok(Effect::new(Arc::new(effect.value) as Value, effect.undo))
                })
            },
        );
        let value = self
            .runtime
            .request(|reply| Command::Call {
                who: self.who,
                key: Some(key.erased()),
                invoke,
                cleanup: self.cleanup,
                label: key.erased().name.into(),
                reply,
            })
            .await?;
        take_output(value)
    }

    /// Run an acquisition under runtime ownership. Once accepted, cancellation
    /// of this caller cannot drop the acquisition before its inverse is stored.
    pub async fn effect<T, F, Fut>(&self, label: impl Into<String>, acquire: F) -> Result<T>
    where
        T: Send + Sync + 'static,
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Effect<T>>> + Send + 'static,
    {
        let invoke = Box::new(
            move |_: Value,
                  _: Option<Policy>|
                  -> crate::BoxFuture<'static, Result<Effect<Value>>> {
                Box::pin(async move {
                    let effect = acquire().await?;
                    Ok(Effect::new(Arc::new(effect.value) as Value, effect.undo))
                })
            },
        );
        let value = self
            .runtime
            .request(|reply| Command::Call {
                who: self.who,
                key: None,
                invoke,
                cleanup: self.cleanup,
                label: label.into(),
                reply,
            })
            .await?;
        take_output(value)
    }
}

fn take_output<T: Any + Send + Sync>(value: Value) -> Result<T> {
    let typed = value
        .downcast::<T>()
        .map_err(|_| Error::TypeMismatch("operation output"))?;
    Arc::try_unwrap(typed).map_err(|_| Error::TypeMismatch("operation output ownership"))
}
