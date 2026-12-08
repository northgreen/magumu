//! 绑定激活代次的受管操作入口；句柄由 Scope 持有，随调用结束释放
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
    /// 同时比较Runtime实例与激活代次；数值相同不能跨宿主互认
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
    /// 返回局部代次标识；此值本身不授予依赖访问权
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
    /// 是否为运行时签发的清理上下文；清理使用已提交依赖
    pub fn is_cleanup(&self) -> bool {
        self.cleanup
    }
    /// 核对上下文是否由指定Runtime签发
    pub fn belongs_to(&self, runtime: &Runtime) -> bool {
        self.runtime.same_instance(runtime)
    }
    /// 请求所属子实例退役，不等待清理；拒绝过期代次或非直属子实例
    pub async fn retire_child(&self, child: FiberId) -> Result<()> {
        self.runtime
            .request(|reply| {
                Command::RetireChild(self.who, child, self.cleanup, reply)
            })
            .await
    }
    /// 获取代码代次的租约签发者，不附带本上下文的依赖权限
    pub fn owner(&self) -> ActivationOwner {
        ActivationOwner {
            runtime: self.runtime.clone(),
            who: self.who,
        }
    }
    /// 从已提交绑定查询真实提供者，依赖未声明或代次无效时返回错误
    pub async fn service_owner(
        &self,
        key: crate::ServiceKey,
    ) -> Result<ActivationOwner> {
        self.runtime
            .request(|reply| {
                Command::ServiceOwner(self.who, key.0, self.cleanup, reply)
            })
            .await
    }

    /// 求值View与声明策略后查询已提交可选绑定；仅合法缺失转为None。
    /// 清理期间仍读取原绑定，不重新发现未来提供者。
    pub async fn optional_service_owner(
        &self,
        key: crate::ServiceKey,
    ) -> Result<Option<ActivationOwner>> {
        self.runtime
            .request(|reply| {
                Command::OptionalServiceOwner(
                    self.who,
                    key.0,
                    self.cleanup,
                    reply,
                )
            })
            .await
    }

    /// 当前调用记账所属的实例与激活代次
    pub fn identity(&self) -> BindingId {
        self.who
    }
    /// 克隆解析视图；其共享策略更新仍实时生效
    pub fn view(&self) -> View {
        self.view.clone()
    }
    /// 检查代次仍处于Loading、Active或Unloading，否则返回StaleActivation
    ///
    /// 只观察状态，不重新解析依赖，也不提供执行期间的租约保护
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
    /// 钉住已安装代次，清理期仍可用；失效返回StaleActivation
    ///
    /// 租约随命令回复传递，未读取回复或取消等待同样会释放计数
    pub async fn pin_installed(&self) -> Result<CallLease> {
        self.runtime
            .request(|reply| Command::Pin(self.who, false, reply))
            .await
    }

    /// 在本代次填充已声明服务槽；未声明、重复或过期时失败
    ///
    /// 激活阶段填充不立即发布，只有Active提供者的已填充槽才参与发现
    pub async fn provide<S: Send + Sync + 'static>(
        &self,
        key: Key<S>,
        service: S,
    ) -> Result<()> {
        self.runtime
            .request(|reply| {
                Command::Provide(
                    self.who,
                    key.erased(),
                    Arc::new(service),
                    reply,
                )
            })
            .await
    }

    /// 在指定视图创建受管子实例，并立即登记请求子实例退役的逆操作
    ///
    /// 父代次失效则拒绝插入；所有权树不替代决定排空顺序的依赖图
    pub async fn spawn(
        &self,
        component: Component,
        view: View,
    ) -> Result<FiberId> {
        self.runtime
            .request(|reply| Command::Insert {
                component,
                parent: Some(self.who),
                view,
                reply,
            })
            .await
    }

    /// 调用已声明服务，逐次合并元数据并在交付结果前登记Effect回执
    ///
    /// 访问、目标或类型校验失败返回对应Error。接受后即使取消等待，
    /// 内核仍完成获取及回执登记，不将服务引用交给调用者
    pub async fn call<S, O>(
        &self,
        key: Key<S>,
        operation: O,
    ) -> Result<O::Output>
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
    pub async fn call_owned<S, M, T, F>(
        &self,
        key: Key<S>,
        invoke: F,
    ) -> Result<T>
    where
        S: Send + Sync + 'static,
        M: crate::Metadata,
        T: Send + Sync + 'static,
        F: FnOnce(Arc<S>, M) -> crate::BoxFuture<'static, Result<Effect<T>>>
            + Send
            + 'static,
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

    /// 在运行时所有权下执行无服务键的资源获取，以label标记清理回执
    ///
    /// 接受后取消等待不会中止获取；获取返回Err必须不遗留未登记资源
    pub async fn effect<T, F, Fut>(
        &self,
        label: impl Into<String>,
        acquire: F,
    ) -> Result<T>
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
    Arc::try_unwrap(typed)
        .map_err(|_| Error::TypeMismatch("operation output ownership"))
}
