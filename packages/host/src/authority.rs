//! 状态权威的稳定存储与可替换控制门面分离；跨ABI只转交DTO和受管Object
use crate::Application;
use composition_compat::{
    ComponentValue, Contract, Effect, Error, ExportObject, GuestContext,
    LocalExecutor, LocalFuture, Object, Result, Value, component_interface,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use tokio::sync::Notify;
mod recovery;
#[cfg(test)]
mod tests;
mod transition;
pub(crate) use recovery::Registry;
pub use transition::Transition;

/// 稳定状态权威的冻结及调用排空观察值
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.authority.status", version = 1)]
pub struct AuthorityStatus {
    /// 每次恢复或解除冻结推进的迁移修订
    pub revision: u64,
    /// 是否已停止接收新的普通门面业务调用
    pub quiesced: bool,
    /// 已进入稳定服务、尚未完成的调用数
    pub in_flight: u64,
}

/// 迁移连续性信封；快照是描述，services与continuity保留原签发者能力
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.authority.state", version = 1)]
pub struct AuthorityState {
    /// 稳定状态主体身份，不用于独立授予权限
    pub identity: u64,
    /// 导出时冻结的修订
    pub revision: u64,
    /// 按稳定所有者声明的Schema校验的业务状态
    pub snapshot: Value,
    /// 名称到原始稳定服务能力，不允许同形伪造对象替换
    pub services: BTreeMap<String, Value>,
    /// 原始状态控制面，持有同一代码保活租约
    pub continuity: Value,
}

type Snapshot = dyn Fn(GuestContext) -> LocalFuture<Result<Value>>;

/// 真实状态继续由原单写者持有；新门面获得连续性能力，不拷贝或导出Rc
#[derive(Clone)]
pub struct Authority(Rc<Store>);
struct Store {
    liveness: std::sync::Arc<()>,
    installation: RefCell<Option<recovery::Installation>>,
    identity: u64,
    revision: Cell<u64>,
    quiesced: Cell<bool>,
    in_flight: Cell<u64>,
    imported: Cell<bool>,
    idle: Notify,
    services: BTreeMap<String, Object>,
    snapshot: Rc<Snapshot>,
    snapshot_schema: composition_compat::ContractDescriptor,
    continuity: RefCell<Option<(LocalExecutor, GuestContext, String)>>,
}
impl Authority {
    /// 建立Dynamic快照权威；服务集合须非空且不重复，不立即安装门面
    pub fn new<F>(services: Vec<Object>, snapshot: F) -> Result<Self>
    where
        F: Fn(GuestContext) -> LocalFuture<Result<Value>> + 'static,
    {
        Self::new_typed::<Value, F>(services, snapshot)
    }

    /// 快照结构由稳定状态所有者声明，导出和导入共享同一契约
    pub fn new_typed<T: ComponentValue, F>(
        services: Vec<Object>,
        snapshot: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext) -> LocalFuture<Result<Value>> + 'static,
    {
        let mut types = BTreeMap::new();
        let shape = T::shape(&mut types);
        let snapshot_schema =
            composition_compat::ContractDescriptor::new(Contract {
                interface: composition_compat::InterfaceId {
                    namespace: "composition".into(),
                    name: "authority_snapshot".into(),
                    major: 1,
                },
                types,
                methods: BTreeMap::from([(
                    "state".into(),
                    composition_compat::Method {
                        arguments: vec![shape],
                        output: composition_compat::Shape::Null,
                    },
                )]),
            })?;
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let mut bound = BTreeMap::new();
        for object in services {
            let name = object.contract().interface.key();
            if bound.insert(name.clone(), object).is_some() {
                return Err(Error::Duplicate(name));
            }
        }
        if bound.is_empty() {
            return Err(Error::InvalidDefinition("状态权威没有服务".into()));
        }
        Ok(Self(Rc::new(Store {
            liveness: std::sync::Arc::new(()),
            installation: RefCell::new(None),
            identity: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            revision: Cell::new(0),
            quiesced: Cell::new(false),
            in_flight: Cell::new(0),
            idle: Notify::new(),
            imported: Cell::new(false),
            services: bound,
            snapshot: Rc::new(snapshot),
            snapshot_schema,
            continuity: RefCell::new(None),
        })))
    }

    /// 为领域名称生成迁移控制协议，实际导出时再校验名称和描述
    pub fn contract(name: &str) -> Contract {
        Transfer::contract_at(composition_compat::InterfaceId {
            namespace: "composition".into(),
            name: format!("authority_{name}"),
            major: 1,
        })
    }

    /// control属于稳定状态owner，门面和旧调用者不延长其他门面的生命周期
    pub fn control(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
        name: &str,
    ) -> Result<Object> {
        let object = Rc::new(Transfer {
            authority: self.clone(),
        })
        .export_owned(
            executor,
            owner.core_owner(),
            Self::contract(name).interface,
        )?;
        *self.0.continuity.borrow_mut() =
            Some((executor.clone(), owner, name.into()));
        Ok(object)
    }

    /// 在stable下发布全部业务门面和迁移sidecar，并登记弱引用用于恢复
    ///
    /// 门面与稳定引擎分离；重建门面不重放Session或Run，挂载失败保留错误
    pub async fn install_facade(
        &self,
        app: &Application,
        stable: &GuestContext,
        name: &str,
        dependencies: Vec<String>,
    ) -> Result<()> {
        let protocol = Self::contract(name);
        let control = self.control(&app.executor(), stable.clone(), name)?;
        let mut contracts = self
            .0
            .services
            .values()
            .map(|object| object.contract().clone())
            .collect::<Vec<_>>();
        contracts.push(protocol);
        let authority = self.clone();
        app.provide_bundle_in(
            stable,
            contracts,
            dependencies.clone(),
            move |owner, executor| {
                let authority = authority.clone();
                let control = control.clone();
                Box::pin(async move {
                    let mut objects = Vec::new();
                    for source in authority.0.services.values() {
                        objects.push(authority.facade(
                            &executor,
                            owner.clone(),
                            source.clone(),
                        )?);
                    }
                    objects.push(control.forward(&executor, owner)?);
                    Ok(objects)
                })
            },
        )
        .await?;
        *self.0.installation.borrow_mut() = Some(recovery::Installation {
            application: app.clone(),
            owner: stable.clone(),
            name: name.into(),
            dependencies,
        });
        app.0.authorities.register(name, self)?;
        Ok(())
    }

    fn facade(
        &self,
        executor: &LocalExecutor,
        owner: GuestContext,
        source: Object,
    ) -> Result<Object> {
        let authority = self.clone();
        Object::export(
            executor,
            owner,
            source.contract().clone(),
            move |caller, method, args| {
                let authority = authority.clone();
                let source = source.clone();
                Box::pin(async move {
                    while authority.0.quiesced.get() && method != "snapshot" {
                        let resumed = authority.0.idle.notified();
                        if !authority.0.quiesced.get() {
                            break;
                        }
                        resumed.await;
                    }
                    authority.0.in_flight.set(authority.0.in_flight.get() + 1);
                    let _guard = Flight(authority.clone());
                    Ok(Effect::read(
                        source.invoke(&caller, &method, args).await?,
                    ))
                })
            },
        )
    }
}
struct Flight(Authority);
impl Drop for Flight {
    fn drop(&mut self) {
        self.0.0.in_flight.set(self.0.0.in_flight.get() - 1);
        self.0.0.idle.notify_waiters();
    }
}
struct Transfer {
    authority: Authority,
}
#[component_interface(
    namespace = "composition",
    name = "authority",
    version = 1
)]
impl Transfer {
    /// 读取冻结状态和在途计数，不获取新的业务资源
    pub fn status(&self) -> Result<AuthorityStatus> {
        Ok(self.status_value())
    }
    /// 从稳定owner重新导出同一主体的控制面，未安装时返回Closed
    pub fn continuity(&self) -> Result<Value> {
        let (executor, owner, name) = self
            .authority
            .0
            .continuity
            .borrow()
            .clone()
            .ok_or(Error::Closed)?;
        self.authority
            .control(&executor, owner, &name)
            .map(Value::Object)
    }
    /// 校验修订后冻结普通业务入口；已进入调用继续排空
    pub fn quiesce(&self, revision: u64) -> Result<AuthorityStatus> {
        self.check_revision(revision)?;
        self.authority.0.quiesced.set(true);
        self.authority.0.imported.set(false);
        Ok(self.status_value())
    }
    /// 等待所有已进入稳定服务的调用完成，不取消业务future
    pub async fn drain(&self) -> Result<AuthorityStatus> {
        while self.authority.0.in_flight.get() != 0 {
            let notified = self.authority.0.idle.notified();
            if self.authority.0.in_flight.get() == 0 {
                break;
            }
            notified.await;
        }
        Ok(self.status_value())
    }
    /// 只在冻结排空时导出；await后再次校验边界，能力持有原owner租约
    pub async fn export_state(
        &self,
        caller: GuestContext,
    ) -> Result<AuthorityState> {
        self.check_drained()?;
        let snapshot = (self.authority.0.snapshot)(caller).await?;
        self.authority
            .0
            .snapshot_schema
            .check_arguments("state", std::slice::from_ref(&snapshot))?;
        self.check_drained()?;
        let (executor, owner, _) = self
            .authority
            .0
            .continuity
            .borrow()
            .clone()
            .ok_or(Error::Closed)?;
        // 状态连续性包含代码租约；替换门面的用户清理完毕前，稳定状态owner不能先卸载
        let lease = Rc::new(owner.core_owner().pin().await?);
        let mut services = BTreeMap::new();
        for (name, object) in &self.authority.0.services {
            services.insert(
                name.clone(),
                Value::Object(object.retain(
                    &executor,
                    owner.clone(),
                    lease.clone(),
                )?),
            );
        }
        let Value::Object(continuity) = self.continuity()? else {
            return Err(Error::Closed);
        };
        Ok(AuthorityState {
            identity: self.authority.0.identity,
            revision: self.authority.0.revision.get(),
            snapshot,
            services,
            continuity: Value::Object(
                continuity.retain(&executor, owner, lease)?,
            ),
        })
    }
    /// 核对主体、修订、快照Schema及全部能力origin和完整指纹
    pub fn validate_state(
        &self,
        state: AuthorityState,
    ) -> Result<AuthorityStatus> {
        self.validate(&state)?;
        Ok(self.status_value())
    }
    /// 验证冻结信封并确认连续性，不复制或重建稳定业务引擎
    pub fn import_state(
        &self,
        state: AuthorityState,
    ) -> Result<AuthorityStatus> {
        self.check_drained()?;
        self.validate(&state)?;
        // 存储和在途资源由稳定owner保持，不重建Session、Run、Buffer或工具事实
        self.authority.0.imported.set(true);
        Ok(self.status_value())
    }
    /// 只在成功导入后解除冻结并推进修订，否则返回InvalidOperation
    pub fn resume(&self, revision: u64) -> Result<AuthorityStatus> {
        if !self.authority.0.imported.get() {
            return Err(Error::InvalidOperation(
                "authority没有已验证导入的状态".into(),
            ));
        }
        self.unfreeze(revision)
    }
    /// 放弃迁移并解除旧权威冻结，不撤销已经发生的外部业务事实
    pub fn abort(&self, revision: u64) -> Result<AuthorityStatus> {
        self.unfreeze(revision)
    }
}
impl Transfer {
    fn unfreeze(&self, revision: u64) -> Result<AuthorityStatus> {
        self.check_revision(revision)?;
        self.authority.0.quiesced.set(false);
        self.authority.0.imported.set(false);
        self.authority.0.revision.set(revision + 1);
        self.authority.0.idle.notify_waiters();
        Ok(self.status_value())
    }
    fn status_value(&self) -> AuthorityStatus {
        AuthorityStatus {
            revision: self.authority.0.revision.get(),
            quiesced: self.authority.0.quiesced.get(),
            in_flight: self.authority.0.in_flight.get(),
        }
    }
    fn check_revision(&self, expected: u64) -> Result<()> {
        let actual = self.authority.0.revision.get();
        if actual != expected {
            return Err(Error::RevisionConflict { expected, actual });
        }
        Ok(())
    }
    fn check_drained(&self) -> Result<()> {
        if !self.authority.0.quiesced.get()
            || self.authority.0.in_flight.get() != 0
        {
            return Err(Error::InvalidOperation(
                "状态权威尚未quiesce/drain".into(),
            ));
        }
        Ok(())
    }
    fn validate(&self, state: &AuthorityState) -> Result<()> {
        self.check_revision(state.revision)?;
        self.authority
            .0
            .snapshot_schema
            .check_arguments("state", std::slice::from_ref(&state.snapshot))?;
        if state.identity != self.authority.0.identity
            || state.services.len() != self.authority.0.services.len()
        {
            return Err(Error::InvalidDefinition(
                "状态连续性主体或服务集合不符".into(),
            ));
        }
        for (name, object) in &self.authority.0.services {
            let Some(Value::Object(candidate)) = state.services.get(name)
            else {
                return Err(Error::InvalidDefinition(
                    "状态缺少受管服务对象".into(),
                ));
            };
            if !candidate.shares_origin(object)
                || candidate.fingerprint() != object.fingerprint()
            {
                return Err(Error::ContractMismatch(name.clone()));
            }
        }
        let (executor, owner, name) = self
            .authority
            .0
            .continuity
            .borrow()
            .clone()
            .ok_or(Error::Closed)?;
        let Value::Object(control) = &state.continuity else {
            return Err(Error::InvalidDefinition(
                "连续性控制面不是Object".into(),
            ));
        };
        let expected = self.authority.control(&executor, owner, &name)?;
        if !control.shares_origin(&expected)
            || control.fingerprint() != expected.fingerprint()
        {
            return Err(Error::ContractMismatch(
                "连续性控制面签发者或契约不符".into(),
            ));
        }
        Ok(())
    }
}
