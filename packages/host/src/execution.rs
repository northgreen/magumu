//! 同一应用的跨线程执行能力与目标域本地视图。
use composition_compat::{
    Error, GuestContext, Interfaces, LocalExecutor, Object, Result, Value,
};
use composition_core::{
    Activation, BoxFuture, Component, ComponentSpec, Context, FiberId, Runtime,
    Snapshot, Step,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// 可发送的应用执行能力；共享原Runtime和目录，保留原根代次。
///
/// 此句柄仅提供受管作用域，应用关闭权仍由Application所有者持有。
#[derive(Clone)]
pub struct ExecutionHandle {
    pub(crate) runtime: Runtime,
    pub(crate) interfaces: Interfaces,
    pub(crate) root: GuestContext,
    pub(crate) identity: Arc<()>,
    pub(crate) instance_id: String,
    pub(crate) started_at: std::time::SystemTime,
    pub(crate) cancellation: CancellationToken,
}

/// 目标线程的执行视图；真实本地对象始终由传入执行器管理。
///
/// 仅提供数据观察及局部Scope，core管理句柄留在应用所有者内。
/// ```compile_fail
/// fn retire_root(host: &composition_host::LocalHost) {
///     let _ = host.runtime();
/// }
/// ```
#[derive(Clone)]
pub struct LocalHost {
    handle: ExecutionHandle,
    executor: LocalExecutor,
}

/// 可发送的受管作用域；显式close确认回收，最后一个克隆释放时仅请求dispose。
#[derive(Clone)]
pub struct ExecutionScope {
    context: GuestContext,
    lease: Arc<Lease>,
}
struct Lease {
    runtime: Runtime,
    id: FiberId,
    released: AtomicBool,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !self.released.load(Ordering::Acquire) {
            let _ = self.runtime.request_dispose(self.id);
        }
    }
}
impl ExecutionHandle {
    /// 为目标LocalSet绑定执行器；沿用原应用图和服务目录。
    pub fn local(&self, executor: LocalExecutor) -> LocalHost {
        LocalHost {
            handle: self.clone(),
            executor,
        }
    }
    /// 比较真实应用身份，而非可伪造的来源标签。
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }
}
impl LocalHost {
    pub(crate) fn runtime(&self) -> Runtime {
        self.handle.runtime.clone()
    }
    /// 读取原应用的权威快照；观察能力仅返回数据，保留原管理边界。
    pub async fn status(&self) -> Result<Snapshot> {
        self.handle.runtime.status().await.map_err(Error::from)
    }
    /// 比较真实应用归属，保持跨域身份一致。
    pub fn same_instance(&self, other: &Self) -> bool {
        self.handle.same_instance(&other.handle)
    }
    /// 目标域执行器；局部视图关闭作用域时保持执行器存活。
    pub fn executor(&self) -> LocalExecutor {
        self.executor.clone()
    }
    /// 原应用实例来源标签。
    pub fn instance_id(&self) -> &str {
        &self.handle.instance_id
    }
    /// 原应用固定启动时钟。
    pub fn started_at(&self) -> std::time::SystemTime {
        self.handle.started_at
    }
    /// 根停止信号的子token；本地取消仅影响子token，根关闭权仍归应用。
    pub fn cancellation(&self) -> CancellationToken {
        self.handle.cancellation.child_token()
    }
    /// 克隆原应用执行能力，供下一目标域建立局部视图。
    pub fn execution_handle(&self) -> ExecutionHandle {
        self.handle.clone()
    }
    /// 继承真实调用者；没有当前调用时归原应用根所有。
    pub async fn scope(
        &self,
        name: impl Into<String>,
        dependencies: Vec<String>,
    ) -> Result<ExecutionScope> {
        let parent =
            composition_compat::active_context().unwrap_or_else(|| {
                self.handle
                    .root
                    .with_interfaces(self.handle.interfaces.clone())
            });
        self.scope_in(&parent, name, dependencies).await
    }
    /// 在同Runtime父代次下建立真实core子组件，继承父视图和目录撤权链。
    pub async fn scope_in(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<String>,
    ) -> Result<ExecutionScope> {
        self.scope_in_with_requirements(
            parent,
            name,
            dependencies
                .into_iter()
                .map(composition_compat::Requirement::required)
                .collect(),
        )
        .await
    }

    /// Open a worker-local scope with optional as well as required services.
    pub async fn scope_in_with_requirements(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<composition_compat::Requirement<String>>,
    ) -> Result<ExecutionScope> {
        if !parent.belongs_to(&self.handle.runtime) {
            return Err(Error::InvalidDefinition(
                "调用父作用域属于其他Runtime".into(),
            ));
        }
        if self.handle.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        self.handle.root.validate_installed().await?;
        let interfaces = parent.interfaces();
        let mut spec = ComponentSpec::new();
        for dependency in dependencies {
            let key = interfaces.service_key(&dependency.target)?;
            spec = match dependency.presence {
                composition_compat::Presence::Required => {
                    spec.inject_service(key)
                }
                composition_compat::Presence::Optional => {
                    spec.inject_optional_service(key)
                }
            };
        }
        let (send, receive) = oneshot::channel();
        let send = Arc::new(Mutex::new(Some(send)));
        let component =
            Component::new(name, spec, move || Capture(send.clone()));
        let id = parent.spawn(component, parent.view()).await?;
        let lease = Arc::new(Lease {
            runtime: self.runtime(),
            id,
            released: AtomicBool::new(false),
        });
        tokio::select! {
            biased;
            _ = self.handle.cancellation.cancelled() => Err(Error::Closed),
            result = async {
                super::lifecycle::wait_active(&self.handle.runtime, id).await?;
                let context = receive.await.map_err(|_| Error::Closed)?;
                Ok(ExecutionScope {
                    context: GuestContext::new(context, interfaces),
                    lease: lease.clone(),
                })
            } => result,
        }
    }
}
struct Capture(Arc<Mutex<Option<oneshot::Sender<Context>>>>);
impl Activation for Capture {
    fn next(
        &mut self,
        context: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        Box::pin(async move {
            if let Some(send) = self.0.lock().expect("作用域激活交接锁").take()
            {
                let _ = send.send(context);
            }
            Ok(Step::done())
        })
    }
}
impl ExecutionScope {
    /// 真实core组件身份。
    pub fn id(&self) -> FiberId {
        self.lease.id
    }
    /// 原始激活上下文；克隆保持实时撤权和代次检查。
    pub fn context(&self) -> GuestContext {
        self.context.clone()
    }
    /// 通过原目录解析本作用域声明的依赖。
    pub async fn require(&self, interface: &str) -> Result<Object> {
        self.context.require_object(interface).await
    }
    /// 受管调用，回执归本作用域所有。
    pub async fn call(
        &self,
        object: &Object,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value> {
        object.invoke(&self.context, method, args).await
    }
    /// 等待真实退役、在途回执排空及树移除；故障保留原状态。
    pub async fn close(self) -> Result<()> {
        super::lifecycle::retire(&self.lease.runtime, self.id()).await?;
        self.lease.released.store(true, Ordering::Release);
        Ok(())
    }
}
