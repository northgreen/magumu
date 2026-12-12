//! 应用组合根。agent与TUI共享此宿主，不在子系统内部创建隐藏Runtime
//!
//! Runtime管理生命周期，LocalExecutor持有本线程的实现，Interfaces统一服务身份。
//! 持有者须在退出LocalSet前显式shutdown；丢弃句柄只提交释放请求，不证明清理完成
extern crate self as composition_host;
use composition_compat::{
    Contract, Definition, Effect, Error, GuestContext, Interfaces, Loader,
    LocalExecutor, LocalFuture, Object, Result, Value,
};
use composition_core::{FiberId, Runtime, Snapshot, View};
mod assembly;
mod execution;
mod execution_config;
mod execution_settings;
mod interactive;
mod lifecycle;
mod placement;
mod ui_domain;
pub use execution::{ExecutionHandle, ExecutionScope, LocalHost};
pub use execution_settings::ExecutionSettings;
pub use ui_domain::UiDomain;
pub mod authority;
pub mod compute;
pub mod configuration;
pub mod graph;
pub mod language;
pub mod ownership;
pub mod portable_assembly;
pub mod product;
mod shared_assembly;
pub use assembly::{ComponentAssembly, InstalledComponent, PreparedAssembly};
pub use composition_compat_macros::Component;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

/// 单线程应用宿主；克隆共享同一根、目录及执行器，不创建独立运行时
#[derive(Clone)]
pub struct Application(Rc<Host>);
struct Host {
    authorities: authority::Registry,
    identity: std::sync::Arc<()>,
    local_view: bool,
    ui_pool: tokio::sync::Mutex<Option<composition_compat::WorkerPool>>,
    control_pool: tokio::sync::Mutex<Option<composition_compat::WorkerPool>>,
    control_thread: Option<std::thread::ThreadId>,
    ui_transaction: tokio::sync::Mutex<Option<ui_domain::Transaction>>,
    ui: RefCell<Option<UiDomain>>,
    execution_code: RefCell<Vec<Box<dyn Send>>>,
    instance_id: String,
    started_at: std::time::SystemTime,
    cancellation: tokio_util::sync::CancellationToken,
    runtime: Runtime,
    executor: LocalExecutor,
    execution: std::sync::Arc<std::sync::Mutex<ExecutionState>>,
    workers: tokio::sync::Mutex<Option<composition_compat::WorkerPool>>,
    execution_transaction:
        tokio::sync::Mutex<Option<execution_config::Transaction>>,
    execution_settings: RefCell<Option<ExecutionSettings>>,
    loader: Rc<Loader>,
    root: RefCell<Option<(FiberId, GuestContext)>>,
    closing: Cell<bool>,
    startup: tokio::sync::Mutex<()>,
}
struct ExecutionState {
    compute: compute::ComputePool,
    domains: Option<Vec<composition_compat::WorkerDomain>>,
}
/// 一次受管调用的所有权作用域；后代资源必须在关闭时完成清理
#[derive(Clone)]
pub struct Scope {
    application: Application,
    id: FiberId,
    context: GuestContext,
    lease: Rc<ScopeLease>,
}
struct ScopeLease {
    runtime: Runtime,
    id: FiberId,
    released: Cell<bool>,
}
impl Drop for ScopeLease {
    fn drop(&mut self) {
        if !self.released.get() {
            let _ = self.runtime.request_dispose(self.id);
        }
    }
}
/// 已挂载服务的管理句柄；组件身份与接口名字分别用于退役和发现
#[derive(Clone)]
pub struct Service {
    /// 已登记契约的版本化名称
    pub interface: String,
    /// 提供者真实core实例，用于所有权退役
    pub component: FiberId,
    application: Application,
}
impl Application {
    /// 判断是否共享同一应用组合根，不比较可伪造的字符串标签
    pub fn same_instance(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0.identity, &other.0.identity)
    }
    /// 必须在LocalSet中创建，真实!Send对象不离开当前线程
    pub fn new() -> Self {
        Self::with_execution_settings(ExecutionSettings::default())
            .expect("默认执行预算有效")
    }
    /// 以严格校验的统一预算建立应用；须在LocalSet中调用。
    pub fn with_execution_settings(
        settings: ExecutionSettings,
    ) -> Result<Self> {
        Self::with_runtime(settings, Runtime::new_local)
    }
    fn with_runtime(
        settings: ExecutionSettings,
        runtime: impl FnOnce() -> Runtime,
    ) -> Result<Self> {
        settings.validate()?;
        let compute = compute::ComputePool::new(
            settings.cpu_concurrency,
            settings.queue_capacity,
            settings.max_waiters,
            settings.max_payload_bytes,
        )?;
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let started_at = std::time::SystemTime::now();
        let time = started_at
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let executor = LocalExecutor::new();
        let interfaces = Interfaces::default();
        let loader = Rc::new(Loader::new(executor.clone(), interfaces));
        Ok(Self(Rc::new(Host {
            authorities: authority::Registry::default(),
            identity: std::sync::Arc::new(()),
            local_view: false,
            ui_pool: tokio::sync::Mutex::new(None),
            control_pool: tokio::sync::Mutex::new(None),
            control_thread: None,
            ui_transaction: tokio::sync::Mutex::new(None),
            ui: RefCell::new(None),
            execution_code: RefCell::new(Vec::new()),
            instance_id: format!(
                "{}-{time:x}-{sequence:x}",
                std::process::id()
            ),
            started_at,
            cancellation: tokio_util::sync::CancellationToken::new(),
            runtime: runtime(),
            executor,
            execution: std::sync::Arc::new(std::sync::Mutex::new(
                ExecutionState {
                    compute,
                    domains: None,
                },
            )),
            workers: tokio::sync::Mutex::new(None),
            execution_transaction: tokio::sync::Mutex::new(None),
            execution_settings: RefCell::new(None),
            loader,
            root: RefCell::new(None),
            closing: Cell::new(false),
            startup: tokio::sync::Mutex::new(()),
        })))
    }
    /// 运行记录的进程/应用来源标签，不是权限令牌；恢复历史不能因数值generation复用而冒充当前调用
    pub fn instance_id(&self) -> &str {
        &self.0.instance_id
    }
    /// 应用实例的启动时钟快照，由各子系统共同复用。
    pub fn started_at(&self) -> std::time::SystemTime {
        self.0.started_at
    }
    /// 可信宿主的同一core管理句柄；普通Kernel不暴露此入口
    pub fn runtime(&self) -> Runtime {
        self.0.runtime.clone()
    }
    /// 根停止信号；业务Run应派生子token，取消不等于已清理
    pub fn cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.0.cancellation.clone()
    }
    /// 请求组合根停止业务；Runtime退役仍由拥有Application的宿主显式执行
    pub fn request_shutdown(&self) {
        self.0.cancellation.cancel();
    }
    /// 克隆本应用唯一的本地执行器，不创建新线程或解释器
    pub fn executor(&self) -> LocalExecutor {
        self.0.executor.clone()
    }
    /// 全应用共享的有界纯计算能力。
    pub fn compute(&self) -> compute::ComputePool {
        self.0.execution.lock().expect("执行配置锁").compute.clone()
    }
    /// 已配置固定域的只读代理；唯一池和最终代码租约由应用持有。
    pub fn workers(&self) -> Option<Vec<composition_compat::WorkerDomain>> {
        self.0.execution.lock().expect("执行配置锁").domains.clone()
    }
    /// 由应用所有者保留域外代码租约；全部worker完成join后才释放。
    pub async fn retain_execution_code(
        &self,
        guard: impl Send + 'static,
    ) -> Result<()> {
        self.ensure_owner()?;
        if self.0.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        self.0.execution_code.borrow_mut().push(Box::new(guard));
        Ok(())
    }
    /// 启动后、业务受理前配置一次固定域与统一计算预算。
    ///
    /// 同配置重复调用幂等；更改已启动预算返回明确错误。
    pub async fn configure_execution(
        &self,
        settings: ExecutionSettings,
    ) -> Result<()> {
        execution_config::configure(self, settings).await
    }
    /// 克隆应用唯一服务目录，登记仍共享原槽身份
    pub fn interfaces(&self) -> Interfaces {
        self.0.loader.interfaces()
    }
    /// 借用同一本地加载器的共享所有权
    pub fn loader(&self) -> Rc<Loader> {
        self.0.loader.clone()
    }
    /// 从已启动根签发跨线程执行能力；共享目录及原根代次。
    pub fn execution_handle(&self) -> Result<ExecutionHandle> {
        if self.0.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        Ok(ExecutionHandle {
            runtime: self.runtime(),
            interfaces: self.interfaces(),
            root: self.root()?,
            identity: self.0.identity.clone(),
            instance_id: self.instance_id().into(),
            started_at: self.started_at(),
            cancellation: self.cancellation(),
        })
    }
    /// 并发安全的幂等启动；关闭后的宿主不能再次启动
    pub async fn start(&self) -> Result<()> {
        // 只用异步锁串行根创建；root的RefCell借用不会跨越挂载或等待
        let _guard = self.0.startup.lock().await;
        if self.0.closing.get() || self.0.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        if self.0.root.borrow().is_some() {
            return Ok(());
        }
        let slot = Rc::new(RefCell::new(None));
        let save = slot.clone();
        let component = self.0.loader.native(
            definition("application.root", vec![], vec![]),
            move |ctx, _| {
                let save = save.clone();
                Box::pin(async move {
                    *save.borrow_mut() = Some(ctx);
                    Ok(Effect::read(Value::Null))
                })
            },
        )?;
        let id = self.0.runtime.insert(component, View::default()).await?;
        self.wait_active(id).await?;
        let context = slot.borrow_mut().take().ok_or(Error::Closed)?;
        *self.0.root.borrow_mut() = Some((id, context));
        tracing::info!(event = "application_started", "统一组件宿主已启动");
        Ok(())
    }
    fn root(&self) -> Result<GuestContext> {
        if self.0.closing.get()
            || (self.0.local_view && self.0.cancellation.is_cancelled())
        {
            return Err(Error::Closed);
        }
        self.0
            .root
            .borrow()
            .as_ref()
            .map(|(_, ctx)| ctx.clone())
            .ok_or(Error::Closed)
    }
    /// 在应用根下按view挂载定义并等待Active；取消观察会请求回收新树
    pub async fn mount(
        &self,
        component: composition_core::Component,
        view: View,
    ) -> Result<FiberId> {
        self.mount_under(self.root()?, component, view).await
    }
    /// 继承同一Runtime父作用域的视图挂载并等待Active，跨宿主父域拒绝
    pub async fn mount_in(
        &self,
        parent: &GuestContext,
        component: composition_core::Component,
    ) -> Result<FiberId> {
        if !parent.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "组件父作用域属于其他Runtime".into(),
            ));
        }
        self.mount_under(parent.clone(), component, parent.view())
            .await
    }
    /// 受信装配者使用隔离View准备候选，所有权仍属于原父节点
    pub async fn mount_in_view(
        &self,
        parent: &GuestContext,
        component: composition_core::Component,
        view: View,
    ) -> Result<FiberId> {
        if !parent.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "候选父作用域属于其他Runtime".into(),
            ));
        }
        self.mount_under(parent.clone(), component, view).await
    }
    async fn mount_under(
        &self,
        parent: GuestContext,
        component: composition_core::Component,
        view: View,
    ) -> Result<FiberId> {
        let id = parent.spawn(component, view).await?;
        let guard = ScopeLease {
            runtime: self.runtime(),
            id,
            released: Cell::new(false),
        };
        self.wait_active(id).await?;
        guard.released.set(true);
        Ok(id)
    }
    /// 在应用根发布无依赖服务；工厂只装配实现，不执行一次性业务任务
    pub async fn provide<F>(
        &self,
        contract: Contract,
        factory: F,
    ) -> Result<Service>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Object>>
            + 'static,
    {
        self.provide_with(contract, vec![], factory).await
    }
    /// 声明契约和依赖、挂载并等待激活。依赖替换可重建工厂，旧对象仍绑定旧代次
    pub async fn provide_with<F>(
        &self,
        contract: Contract,
        dependencies: Vec<String>,
        factory: F,
    ) -> Result<Service>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Object>>
            + 'static,
    {
        self.provide_in(&self.root()?, contract, dependencies, factory)
            .await
    }
    /// 将服务归指定父作用域所有；父作用域退役也会回收该服务
    pub async fn provide_in<F>(
        &self,
        parent: &GuestContext,
        contract: Contract,
        dependencies: Vec<String>,
        factory: F,
    ) -> Result<Service>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Object>>
            + 'static,
    {
        if !parent.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "组件父作用域属于其他Runtime".into(),
            ));
        }
        let interface = self.interfaces().declare_contract(contract)?;
        let name = interface.clone();
        let ex = self.executor();
        let factory = Rc::new(factory);
        let component = self.0.loader.native(
            definition(
                &format!("service:{interface}"),
                dependencies,
                vec![interface.clone()],
            ),
            move |owner, _| {
                let ex = ex.clone();
                let factory = factory.clone();
                Box::pin(async move {
                    let object = factory(owner.clone(), ex.clone()).await?;
                    owner.provide_object(&ex, object).await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )?;
        let id = self
            .mount_under(parent.clone(), component, parent.view())
            .await?;
        tracing::info!(
            event = "service_mounted",
            interface = %name,
            "服务组件已挂载"
        );
        Ok(Service {
            interface,
            component: id,
            application: self.clone(),
        })
    }
    /// 以真实受管调用者为父创建依赖作用域，无同宿主调用者时挂到根
    ///
    /// 等待激活失败或超时返回错误；最后句柄Drop仅提交自动dispose
    pub async fn scope(
        &self,
        name: impl Into<String>,
        dependencies: Vec<String>,
    ) -> Result<Scope> {
        let parent = composition_compat::active_context()
            .filter(|context| context.belongs_to(&self.runtime()))
            .map(Ok)
            .unwrap_or_else(|| self.root())?;
        self.scope_in(&parent, name, dependencies).await
    }
    /// 可信宿主的长寿命代码作用域，不继承当前动作/请求的临时资源归属
    pub async fn scope_root(
        &self,
        name: impl Into<String>,
        dependencies: Vec<String>,
    ) -> Result<Scope> {
        self.scope_in(&self.root()?, name, dependencies).await
    }
    /// 同一状态权威可发布公开与受限接口，但仍只有一个组件身份和生命周期
    pub async fn provide_bundle_in<F>(
        &self,
        parent: &GuestContext,
        contracts: Vec<Contract>,
        dependencies: Vec<String>,
        factory: F,
    ) -> Result<FiberId>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>>
            + 'static,
    {
        if !parent.belongs_to(&self.runtime()) || contracts.is_empty() {
            return Err(Error::InvalidDefinition("无效的接口组合装配".into()));
        }
        let names = contracts
            .into_iter()
            .map(|contract| self.interfaces().declare_contract(contract))
            .collect::<Result<Vec<_>>>()?;
        let expected = names
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        if expected.len() != names.len() {
            return Err(Error::InvalidDefinition("组合接口重复".into()));
        }
        let executor = self.executor();
        let factory = Rc::new(factory);
        let component = self.loader().native(
            definition(&format!("bundle:{}", names[0]), dependencies, names),
            move |owner, _| {
                let executor = executor.clone();
                let factory = factory.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    let objects =
                        factory(owner.clone(), executor.clone()).await?;
                    let actual = objects
                        .iter()
                        .map(|object| object.contract().interface.key())
                        .collect::<std::collections::BTreeSet<_>>();
                    if actual != expected || objects.len() != expected.len() {
                        return Err(Error::InvalidContract(
                            "工厂返回接口与声明不一致".into(),
                        ));
                    }
                    for object in objects {
                        owner.provide_object(&executor, object).await?;
                    }
                    Ok(Effect::read(Value::Null))
                })
            },
        )?;
        self.mount_under(parent.clone(), component, parent.view())
            .await
    }
    /// 在指定同宿主父代次下创建作用域，继承视图并等待所声明依赖就绪
    pub async fn scope_in(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<String>,
    ) -> Result<Scope> {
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
    /// 继承真实父代次和视图；可选依赖缺席仍激活，绑定冻结到本次激活。
    pub async fn scope_in_with_requirements(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<composition_compat::Requirement<String>>,
    ) -> Result<Scope> {
        self.scope_in_view_with_requirements(
            parent,
            name,
            dependencies,
            parent.view(),
        )
        .await
    }
    /// 可信装配者检查隔离候选，Scope不改变原父节点的视图
    pub async fn scope_view(
        &self,
        name: impl Into<String>,
        dependencies: Vec<String>,
        view: View,
    ) -> Result<Scope> {
        self.scope_in_view(&self.root()?, name, dependencies, view)
            .await
    }
    /// 以明确父代次和独立view创建调用作用域，不改变父视图
    ///
    /// 跨Runtime拒绝；激活超时只结束观察，回收仍由core排空已接受工作
    pub async fn scope_in_view(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<String>,
        view: View,
    ) -> Result<Scope> {
        self.scope_in_view_with_requirements(
            parent,
            name,
            dependencies
                .into_iter()
                .map(composition_compat::Requirement::required)
                .collect(),
            view,
        )
        .await
    }
    async fn scope_in_view_with_requirements(
        &self,
        parent: &GuestContext,
        name: impl Into<String>,
        dependencies: Vec<composition_compat::Requirement<String>>,
        view: View,
    ) -> Result<Scope> {
        if !parent.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "调用父作用域属于其他Runtime".into(),
            ));
        }
        let slot = Rc::new(RefCell::new(None));
        let save = slot.clone();
        let name = name.into();
        let component = self.0.loader.native(
            definition_with_requirements(&name, dependencies, vec![]),
            move |ctx, _| {
                let save = save.clone();
                Box::pin(async move {
                    *save.borrow_mut() = Some(ctx);
                    Ok(Effect::read(Value::Null))
                })
            },
        )?;
        let id = self.mount_under(parent.clone(), component, view).await?;
        let context = slot.borrow_mut().take().ok_or(Error::Closed)?;
        Ok(Scope {
            application: self.clone(),
            id,
            context,
            lease: Rc::new(ScopeLease {
                runtime: self.runtime(),
                id,
                released: Cell::new(false),
            }),
        })
    }
    async fn wait_active(&self, id: FiberId) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(5),
            lifecycle::wait_active(&self.0.runtime, id),
        )
        .await
        .map_err(|_| {
            Error::InvalidDefinition("组件依赖未就绪或激活超过5秒".into())
        })?
    }
    /// 请求退役并等待局部树排空和移除；已移除幂等成功，故障保留为错误
    ///
    /// 五秒限制观察，不中止逆操作；不调用全局settle阻塞无关请求
    pub async fn retire(&self, id: FiberId) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(5),
            lifecycle::retire(&self.0.runtime, id),
        )
        .await
        .map_err(|_| {
            Error::InvalidDefinition("组件退役仍有在途调用或依赖".into())
        })??;
        Ok(())
    }
    /// 获取同一core的真实状态快照，不维护第二份生命周期投影
    pub async fn status(&self) -> Result<Snapshot> {
        self.0.runtime.status().await.map_err(Error::from)
    }
    /// 查询默认视图的可发现身份；未知接口或无Active提供者返回None
    pub async fn provider(
        &self,
        interface: &str,
    ) -> Result<Option<composition_core::BindingId>> {
        let key = match self.interfaces().service_key(interface) {
            Ok(key) => key,
            Err(Error::UnknownInterface(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.runtime()
            .provider(key, View::default())
            .await
            .map_err(Error::from)
    }
    /// 取消业务后依次移除根树、关闭Runtime、关闭Executor
    ///
    /// 清理故障立即保留错误，不能强行清空；须在退出LocalSet前显式等待
    pub async fn shutdown(&self) -> Result<()> {
        self.ensure_owner()?;
        self.0.cancellation.cancel();
        self.0.closing.set(true);
        let ui_configuration = ui_domain::finish(self).await;
        let configuration = execution_config::finish(self).await;
        let _startup = self.0.startup.lock().await;
        let snapshot = self.0.runtime.status().await?;
        for root in snapshot
            .fibers
            .iter()
            .filter(|status| status.parent.is_none())
        {
            // 根关闭持有完整排空责任，慢检查点沿真实回执完成。
            // 单次Scope观察的五秒限制不适用于整个应用的最终回收。
            lifecycle::retire(&self.0.runtime, root.id).await?;
        }
        // 工厂可捕获Application；先移除树才能打断Rc环，之后才能关闭命令通道
        self.0.runtime.shutdown().await?;
        self.0.root.borrow_mut().take();
        self.0.executor.close().await?;
        // 纯计算也可能仍在执行模块代码，最终保活覆盖它与工作域TLS退出。
        self.compute().close().await?;
        let mut workers = self.0.workers.lock().await;
        if let Some(pool) = workers.as_mut() {
            pool.close().await?;
        }
        workers.take();
        self.0.execution.lock().expect("执行配置锁").domains.take();
        let mut ui_pool = self.0.ui_pool.lock().await;
        if let Some(pool) = ui_pool.as_mut() {
            pool.close().await?;
        }
        ui_pool.take();
        self.0.ui.borrow_mut().take();
        let mut control_pool = self.0.control_pool.lock().await;
        if let Some(pool) = control_pool.as_mut() {
            pool.close().await?;
        }
        control_pool.take();
        self.0.execution_code.borrow_mut().clear();
        tracing::info!(event = "application_stopped", "统一组件宿主已清理");
        configuration.and(ui_configuration)
    }
}
impl Default for Application {
    fn default() -> Self {
        Self::new()
    }
}
impl Scope {
    /// 克隆所属应用，不创建新的组合根
    pub fn application(&self) -> Application {
        self.application.clone()
    }
    /// 作用域对应的真实core实例身份
    pub fn id(&self) -> FiberId {
        self.id
    }
    /// 克隆调用上下文；上下文本身不延长已关闭代次的有效期
    pub fn context(&self) -> GuestContext {
        self.context.clone()
    }
    /// 解析本作用域声明的依赖，保留撤权、指纹和core访问错误
    pub async fn require(&self, interface: &str) -> Result<Object> {
        self.context.require_object(interface).await
    }
    /// 通过Object受管调用；回执记在本作用域，取消等待不中止已接受操作
    pub async fn call(
        &self,
        object: &Object,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value> {
        object.invoke(&self.context, method, args).await
    }
    /// 等待真实退役和资源清理，成功后使同一作用域的所有克隆代次失效
    pub async fn close(self) -> Result<()> {
        self.application.retire(self.id).await?;
        self.lease.released.set(true);
        Ok(())
    }
}
impl Service {
    /// 同步提交dispose，后续由core排空并移除；返回不证明清理完成
    pub fn request_retire(&self) -> Result<()> {
        self.application
            .runtime()
            .request_dispose(self.component)
            .map_err(Error::from)
    }
    /// 尝试移除已排空树；尚不可移除返回false，不等待无关长调用
    pub async fn try_reap(&self) -> Result<bool> {
        match self.application.runtime().remove_tree(self.component).await {
            Ok(()) | Err(composition_core::Error::UnknownFiber(_)) => Ok(true),
            Err(composition_core::Error::NotRemovable(_)) => Ok(false),
            Err(error) => Err(Error::Core(error)),
        }
    }
    /// 显式等待该服务树退役；仅丢弃Service不会启动异步清理
    pub async fn retire(self) -> Result<()> {
        self.application.retire(self.component).await
    }
}
fn owns(snapshot: &Snapshot, owner: FiberId, mut child: FiberId) -> bool {
    for _ in 0..snapshot.fibers.len() {
        if owner == child {
            return true;
        }
        let Some(parent) = snapshot.get(child).and_then(|status| status.parent)
        else {
            return false;
        };
        child = parent;
    }
    false
}
fn definition(
    name: &str,
    inject: Vec<String>,
    provide: Vec<String>,
) -> Definition {
    definition_with_requirements(
        name,
        inject
            .into_iter()
            .map(composition_compat::Requirement::required)
            .collect(),
        provide,
    )
}
fn definition_with_requirements(
    name: &str,
    inject: Vec<composition_compat::Requirement<String>>,
    provide: Vec<String>,
) -> Definition {
    Definition {
        name: name.into(),
        backend: "host".into(),
        source: String::new(),
        inject,
        provide,
    }
}
