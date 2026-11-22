//! 绑定激活代次的受管操作入口，而非可长期持有的裸服务引用
//!
//! 调用携带所属实例和View，内核复核依赖并接管回执；清理上下文保留已提交绑定。
//! Context的克隆不延长代次生命周期，代码执行期间需由CallLease显式钉住
use crate::{
    BindingId, Component, Effect, Error, FiberId, Key, Operation, Result, View,
    coeffect::{Policy, Value},
    runtime::{Runtime, protocol::Command},
};
use std::{any::Any, future::Future, sync::Arc};

/// 绑定某次激活的能力上下文；克隆不延长激活生命周期
#[derive(Clone)]
pub struct Context {
    pub(crate) runtime: Runtime,
    pub(crate) who: BindingId,
    pub(crate) view: View,
    pub(crate) cleanup: bool,
}
/// 在途调用的代码租约；Drop只排队Unpin，生命周期推进由内核协调器完成
pub struct CallLease {
    pub(crate) runtime: Runtime,
    pub(crate) who: BindingId,
}
/// 只能钉住所属代次，不能借此获得提供者的依赖访问权限
#[derive(Clone)]
pub struct ActivationOwner {
    pub(crate) runtime: Runtime,
    pub(crate) who: BindingId,
}
impl ActivationOwner {
    pub fn same_owner(&self, other: &Self) -> bool {
        self.runtime.same_instance(&other.runtime) && self.who == other.who
    }
    /// BindingId只在一个Runtime内唯一，跨宿主核对对象归属时不能只比较数值
    pub fn belongs_to(&self, runtime: &Runtime) -> bool {
        self.runtime.same_instance(runtime)
    }
    /// 仅允许仍对外生效的当前代次，不接受退役中的新业务调用
    pub async fn pin_live(&self) -> Result<CallLease> {
        self.runtime
            .request(|reply| Command::Pin(self.who, true, reply))
            .await
    }
    pub fn identity(&self) -> BindingId {
        self.who
    }
    /// 钉住原代次，允许已安装代码在受管清理期间继续使用；新业务入口使用pin_live
    pub async fn pin(&self) -> Result<CallLease> {
        self.runtime
            .request(|reply| Command::Pin(self.who, false, reply))
            .await
    }
}
impl Drop for CallLease {
    fn drop(&mut self) {
        let _ = self.runtime.tx.send(Command::Unpin(self.who));
    }
}
impl Context {
    pub fn is_cleanup(&self) -> bool {
        self.cleanup
    }
    pub fn belongs_to(&self, runtime: &Runtime) -> bool {
        self.runtime.same_instance(runtime)
    }
    pub async fn retire_child(&self, child: FiberId) -> Result<()> {
        self.runtime
            .request(|reply| Command::RetireChild(self.who, child, self.cleanup, reply))
            .await
    }
    pub fn owner(&self) -> ActivationOwner {
        ActivationOwner {
            runtime: self.runtime.clone(),
            who: self.who,
        }
    }
    pub async fn service_owner(&self, key: crate::ServiceKey) -> Result<ActivationOwner> {
        self.runtime
            .request(|reply| Command::ServiceOwner(self.who, key.0, self.cleanup, reply))
            .await
    }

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
            .request(|reply| Command::Pin(self.who, false, reply))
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

    /// 原生与动态适配共用原服务槽，不返回可在记账范围外使用的服务引用
    pub async fn call_owned<S, M, T, F>(&self, key: Key<S>, invoke: F) -> Result<T>
    where
        S: Send + Sync + 'static,
        M: crate::Metadata,
        T: Send + Sync + 'static,
        F: FnOnce(Arc<S>, M) -> crate::BoxFuture<'static, Result<Effect<T>>> + Send + 'static,
    {
        let call = Box::new(
            move |value: Value,
                  policy: Option<Policy>|
                  -> crate::BoxFuture<'static, Result<Effect<Value>>> {
                Box::pin(async move {
                    let service = value
                        .downcast::<S>()
                        .map_err(|_| Error::TypeMismatch("owned service"))?;
                    let metadata = policy
                        .map(|p| {
                            p.value
                                .downcast_ref::<M>()
                                .cloned()
                                .ok_or(Error::TypeMismatch("owned metadata"))
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let effect = invoke(service, metadata).await?;
                    Ok(Effect::new(Arc::new(effect.value) as Value, effect.undo))
                })
            },
        );
        let value = self
            .runtime
            .request(|reply| Command::Call {
                who: self.who,
                key: Some(key.erased()),
                invoke: call,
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
