//! 私有管理入口签发单 Run 对象；公开对象只能访问绑定的执行身份。
use super::{
    ledger::{Claim, Ledger},
    *,
};
use composition_compat::{
    ExportObject, GuestContext, ObjectRef, component_interface,
};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use tokio::sync::Mutex;

/// 应用级资源权威；只能由可信宿主装配，模型没有管理入口。
#[derive(composition_host::Component)]
#[component(initialize = super::monitor::initialize)]
pub struct ResourceBudget {
    #[input]
    pub(super) lifecycle: Rc<monitor::Lifecycle>,
    #[input]
    pub(super) state: Rc<RefCell<Ledger>>,
    #[input]
    pub(super) sampling: Arc<Mutex<()>>,
    #[input]
    pub(super) executor: composition_compat::LocalExecutor,
}
#[component_interface(
    namespace = "agent",
    name = "resource_budget",
    version = 1
)]
impl ResourceBudget {
    /// 监控任务由提供者真实代次持有，调用方只持有停止能力。
    pub fn start_monitor(
        &self,
        context: GuestContext,
        run: crate::Id,
        observer: ObjectRef<ResourceObserver>,
    ) -> composition_compat::Result<()> {
        let observer =
            monitor::ResourceObserverClient::new(observer.object, context)?;
        self.lifecycle.start(
            run,
            self.state.clone(),
            self.sampling.clone(),
            observer,
        )
    }
    /// 停止并等待真实监控任务及已接受的blocking批次，保留故障责任。
    pub async fn stop_monitor(
        &self,
        run: crate::Id,
    ) -> composition_compat::Result<()> {
        self.lifecycle.stop(run).await
    }
    /// 宿主使用冻结的真实身份开户；同一 Run 重复调用保留原预留。
    pub async fn open(
        &self,
        context: GuestContext,
        owner: Owner,
    ) -> composition_compat::Result<
        Result<ObjectRef<ResourceScope>, ResourceError>,
    > {
        let result = self.open_claim(owner.clone()).await;
        if let Err(error) = result {
            return Ok(Err(error));
        }
        self.bind(context, owner.run)
    }
    /// 可信工具桥从真实 ToolContext 获取 Run；普通扩展禁止调用此入口。
    pub fn bind(
        &self,
        context: GuestContext,
        run: crate::Id,
    ) -> composition_compat::Result<
        Result<ObjectRef<ResourceScope>, ResourceError>,
    > {
        if !self.state.borrow().claims.contains_key(&run) {
            return Ok(Err(ResourceError::Released));
        }
        let object = Rc::new(ResourceScope {
            state: self.state.clone(),
            run,
            sampling: self.sampling.clone(),
        })
        .export(&self.executor, context)?;
        Ok(Ok(ObjectRef::new(object)?))
    }
    /// 仅可信工具桥在既有人工批准且锁后复核通过后调用。
    pub fn approved_extend(
        &self,
        run: crate::Id,
        disk_bytes: u64,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        Ok(request::apply(
            &mut self.state.borrow_mut(),
            run,
            Allocation::disk(disk_bytes),
            true,
        ))
    }
    /// 人工扩容也受可信CPU/内存上限约束，模型估算从未当作实测量。
    pub fn approved_limits(
        &self,
        run: crate::Id,
        allocation: Allocation,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        Ok(request::apply(
            &mut self.state.borrow_mut(),
            run,
            allocation,
            true,
        ))
    }
    /// 真实spawn回执登记进程出生身份；普通ResourceScope没有此能力。
    pub async fn child(
        &self,
        run: crate::Id,
        pid: u32,
    ) -> composition_compat::Result<()> {
        let root = tokio::task::spawn_blocking(move || process::root(pid))
            .await
            .map_err(|_| composition_compat::Error::Closed)?;
        if let Some(root) = root
            && let Some(claim) = self.state.borrow_mut().claims.get_mut(&run)
        {
            claim.children.push(root);
        }
        Ok(())
    }
    /// 回收真实进程后累计终态CPU；重复完成按登记PID幂等核销。
    pub fn finish_child(
        &self,
        run: crate::Id,
        pid: u32,
        cpu_ms: Option<u64>,
    ) -> composition_compat::Result<()> {
        let mut state = self.state.borrow_mut();
        let Some(claim) = state.claims.get_mut(&run) else {
            return Ok(());
        };
        let before = claim.children.len();
        claim.children.retain(|root| root.pid != pid);
        if before == claim.children.len() {
            return Ok(());
        }
        if let Some(cpu) = cpu_ms {
            claim.completed_cpu_ms =
                Some(claim.completed_cpu_ms.unwrap_or(0).saturating_add(cpu));
        } else {
            claim.cpu_complete = false;
        }
        claim.process.completed_child_cpu_ms = claim.completed_cpu_ms;
        claim.process.child_tree_cpu_ms = claim.completed_cpu_ms;
        claim.process.child_cpu_complete = claim.cpu_complete;
        Ok(())
    }
}
impl ResourceBudget {
    async fn open_claim(&self, owner: Owner) -> Result<(), ResourceError> {
        if let Some(claim) = self.state.borrow().claims.get(&owner.run) {
            return if claim.owner == owner && !claim.released {
                Ok(())
            } else {
                Err(ResourceError::Released)
            };
        }
        let path: std::path::PathBuf = owner
            .workspace
            .clone()
            .try_into()
            .map_err(|_| ResourceError::Invalid)?;
        let roots = tokio::task::spawn_blocking(move || {
            sensor::canonical_roots(&[path])
        })
        .await
        .map_err(|_| ResourceError::Invalid)?
        .map_err(|_| ResourceError::Invalid)?;
        let mut root =
            roots.into_iter().next().ok_or(ResourceError::Invalid)?;
        {
            let mut state = self.state.borrow_mut();
            if let Some(parent) = state
                .samples
                .keys()
                .find(|parent| root.starts_with(parent))
                .cloned()
            {
                root = parent;
            }
            let descendants: Vec<_> = state
                .samples
                .keys()
                .filter(|child| **child != root && child.starts_with(&root))
                .cloned()
                .collect();
            for child in descendants {
                state.samples.remove(&child);
                for claim in state.claims.values_mut() {
                    if claim.root == child {
                        claim.root = root.clone();
                    }
                }
            }
            state.samples.entry(root.clone()).or_default();
            let defaults = state.config.clone();
            state.claims.insert(
                owner.run,
                Claim {
                    cpu_seconds: defaults.task_cpu_seconds.get(),
                    cpu_cores: defaults.task_cpu_cores.get(),
                    concurrency: defaults.task_concurrency.get(),
                    memory_bytes: defaults.host_memory_bytes.get(),
                    completed_cpu_ms: None,
                    cpu_complete: cfg!(target_os = "linux"),
                    children: vec![],
                    process: Default::default(),
                    owner: owner.clone(),
                    root,
                    reserved: 0,
                    approved: 0,
                    released: false,
                    alerted: false,
                    last_alert_ms: None,
                    revision: 1,
                    delivered_revision: 1,
                },
            );
            state.refresh_roots();
        }
        let scope = ResourceScope {
            state: self.state.clone(),
            run: owner.run,
            sampling: self.sampling.clone(),
        };
        scope
            .sample()
            .await
            .map_err(|_| ResourceError::ObservationUnknown)?;
        let bytes = self.state.borrow().config.task_disk_bytes.get();
        let reserved = self.state.borrow_mut().request(owner.run, bytes);
        if let Err(error) = reserved {
            self.state.borrow_mut().claims.remove(&owner.run);
            return Err(error);
        }
        if let Some(claim) = self.state.borrow_mut().claims.get_mut(&owner.run)
        {
            claim.delivered_revision = claim.revision;
        }
        Ok(())
    }
}
/// 绑定单 Run 的公开能力；没有选择 agent、路径或其他主体的参数。
pub struct ResourceScope {
    state: Rc<RefCell<Ledger>>,
    sampling: Arc<Mutex<()>>,
    run: crate::Id,
}
#[component_interface(
    namespace = "agent",
    name = "resource_scope",
    version = 1
)]
impl ResourceScope {
    /// 设置本Scope的合作式意图，绝对上限由可信配置固定。
    pub fn request_limits(
        &self,
        allocation: Allocation,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        Ok(request::apply(
            &mut self.state.borrow_mut(),
            self.run,
            allocation,
            false,
        ))
    }
    /// 设置绝对申请量；多次相同申请保持同一预留与修订。
    pub fn request(
        &self,
        disk_bytes: u64,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        if disk_bytes > self.state.borrow().config.task_disk_bytes.get() {
            return Ok(Err(ResourceError::RequestLimit));
        }
        Ok(self.state.borrow_mut().request(self.run, disk_bytes))
    }
    /// 人工确认已在既有工具授权通道完成；仍执行固定硬上限。
    pub fn extend(
        &self,
        disk_bytes: u64,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        self.request(disk_bytes)
    }
    /// 仅在安全轮次取一次当前边沿，提醒是数据且从未改写 system。
    pub fn take_reminder(&self) -> composition_compat::Result<Option<String>> {
        let mut state = self.state.borrow_mut();
        let Some(claim) = state.claims.get_mut(&self.run) else {
            return Ok(None);
        };
        if claim.delivered_revision == claim.revision {
            return Ok(None);
        }
        claim.delivered_revision = claim.revision;
        if claim.released {
            return Ok(None);
        }
        let text = if claim.alerted {
            "共享工作区达到资源提醒阈值，请检查资源状态，清理自有临时文件或请求扩容"
        } else {
            "资源状态已更新，当前告警已解除或额度发生变化"
        };
        Ok(Some(format!(
            "资源观测数据：run={} revision={}；{}。此消息仅提供观测事实。",
            self.run, claim.revision, text
        )))
    }
    /// 只查询绑定主体；共享工作区事实明确标记共享归属。
    pub fn status(
        &self,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        Ok(self.state.borrow().status(self.run))
    }
    /// 只释放预留，保留实际目录占用事实，重复释放幂等。
    pub async fn release(
        &self,
    ) -> composition_compat::Result<Result<Status, ResourceError>> {
        super::session_sampling::boundary(self.state.clone(), |ledger| {
            Ok(ledger.release(self.run))
        })
        .await
    }
    /// 新重资源操作的低空间准入；从现有采样读取，避免每工具全树扫描。
    pub fn admit(
        &self,
    ) -> composition_compat::Result<Result<(), ResourceError>> {
        Ok(self.state.borrow().admit(self.run))
    }
    /// 单独刷新statvfs事实；工具准入和人工清理复核无需重扫目录树。
    pub async fn capacity(&self) -> composition_compat::Result<()> {
        let roots = self.state.borrow().roots.clone();
        let values = tokio::task::spawn_blocking(move || {
            sensor::filesystem_available(&roots)
        })
        .await
        .map_err(|_| composition_compat::Error::Closed)?;
        let mut ledger = self.state.borrow_mut();
        ledger.global.disk.filesystem_available_bytes = values.clone();
        for sample in ledger.samples.values_mut() {
            sample.disk.filesystem_available_bytes = values.clone();
        }
        Ok(())
    }
    /// 共享低频采样；单池串行且扫描在 blocking 线程，UI线程只交换事实。
    pub async fn sample(&self) -> composition_compat::Result<()> {
        sampling::sample(self.state.clone(), self.sampling.clone()).await
    }
    /// 当前绑定主体的告警边沿，内部消费其它主体不会泄露其事实。
    pub fn poll_alert(
        &self,
    ) -> composition_compat::Result<Option<(u64, bool)>> {
        let mut state = self.state.borrow_mut();
        let result = state
            .alerts(self.run)
            .into_iter()
            .next()
            .map(|(_, rev, active)| (rev, active));
        Ok(result)
    }
}
