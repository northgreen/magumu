//! 监控任务归组件代次所有，真实清理回执等待任务退出及blocking批次排空。
use super::{ledger::Ledger, *};
use composition_compat::{
    Effect, ExportObject, GuestContext, LocalExecutor, ObjectRef, Value,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Lifecycle {
    shared: RefCell<Option<Monitor>>,
    tasks: RefCell<BTreeMap<crate::Id, Monitor>>,
    closing: Cell<bool>,
    fault: RefCell<Option<String>>,
}
struct Monitor {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<composition_compat::Result<()>>,
}
impl Lifecycle {
    pub fn start(
        &self,
        run: crate::Id,
        state: Rc<RefCell<Ledger>>,
        gate: Arc<Mutex<()>>,
        observer: ResourceObserverClient,
    ) -> composition_compat::Result<()> {
        if self.closing.get() {
            return Err(composition_compat::Error::Closed);
        }
        if self.tasks.borrow().contains_key(&run) {
            return Ok(());
        }
        let cancel = CancellationToken::new();
        let task = tokio::task::spawn_local(observe(
            state,
            gate,
            run,
            observer,
            cancel.clone(),
        ));
        self.tasks
            .borrow_mut()
            .insert(run, Monitor { cancel, task });
        Ok(())
    }
    pub async fn stop(&self, run: crate::Id) -> composition_compat::Result<()> {
        let monitor = self.tasks.borrow_mut().remove(&run);
        if let Some(monitor) = monitor {
            self.drain(monitor).await?;
        }
        Ok(())
    }
    async fn drain(&self, monitor: Monitor) -> composition_compat::Result<()> {
        monitor.cancel.cancel();
        let result = monitor
            .task
            .await
            .map_err(|_| composition_compat::Error::Closed)
            .and_then(|result| result);
        if result.is_err() {
            *self.fault.borrow_mut() = Some("资源监控回收失败".into());
        }
        result
    }
    async fn shutdown(
        &self,
        state: Rc<RefCell<Ledger>>,
    ) -> composition_compat::Result<()> {
        self.closing.set(true);
        state.borrow().session_cancel.cancel();
        let shared = self.shared.borrow_mut().take();
        if let Some(shared) = shared {
            self.drain(shared).await?;
        }
        let tasks = std::mem::take(&mut *self.tasks.borrow_mut());
        for monitor in tasks.values() {
            monitor.cancel.cancel();
        }
        for (_, monitor) in tasks {
            let _ = self.drain(monitor).await;
        }
        if let Some(fault) = self.fault.borrow().clone() {
            return Err(composition_compat::Error::InvalidOperation(fault));
        }
        let mut ledger = state.borrow_mut();
        if ledger
            .sessions
            .0
            .values()
            .any(|session| !session.children.is_empty())
        {
            return Err(composition_compat::Error::InvalidOperation(
                "仍有共享服务器进程责任，资源组件保持Faulted".into(),
            ));
        }
        if ledger
            .claims
            .values()
            .any(|claim| !claim.children.is_empty())
        {
            return Err(composition_compat::Error::InvalidOperation(
                "仍有登记工具进程责任，资源组件保持Faulted".into(),
            ));
        }
        for claim in ledger.claims.values_mut() {
            claim.reserved = 0;
            claim.released = true;
            claim.revision += 1;
        }
        // 实际占用仍在ledger中；仅完整排空的代次可以清除活动预留。
        Ok(())
    }
}
pub(super) async fn initialize(
    instance: ResourceBudget,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<ResourceBudget> {
    let lifecycle = instance.lifecycle.clone();
    let state = instance.state.clone();
    let cancel = CancellationToken::new();
    let task =
        tokio::task::spawn_local(observe_shared(state.clone(), cancel.clone()));
    *lifecycle.shared.borrow_mut() = Some(Monitor { cancel, task });
    let endpoint = executor.endpoint(move |_, _| {
        let lifecycle = lifecycle.clone();
        let state = state.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| {
                    Box::pin(async move { lifecycle.shutdown(state).await })
                }),
            ))
        })
    })?;
    owner.invoke(endpoint, Value::Null).await?;
    Ok(instance)
}
async fn observe_shared(
    state: Rc<RefCell<Ledger>>,
    cancel: CancellationToken,
) -> composition_compat::Result<()> {
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            _ = tick.tick() => {},
        }
        let result = super::session_processes::sample(state.clone()).await;
        if cancel.is_cancelled() {
            return Ok(());
        }
        result?;
    }
}
async fn observe(
    state: Rc<RefCell<Ledger>>,
    gate: Arc<Mutex<()>>,
    run: crate::Id,
    observer: ResourceObserverClient,
    cancel: CancellationToken,
) -> composition_compat::Result<()> {
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            _ = tick.tick() => {},
        }
        // 扫描已经接受后完整等它排空，取消只阻止下一批。
        sampling::sample(state.clone(), gate.clone()).await?;
        let notice = {
            let mut ledger = state.borrow_mut();
            ledger.alerts(run).into_iter().next().and_then(
                |(_, revision, active)| {
                    ledger
                        .status(run)
                        .ok()
                        .map(|status| (revision, active, status))
                },
            )
        };
        if let Some((revision, active, status)) = notice {
            observer.changed(revision, active, status).await?;
        }
    }
}
/// 单Run的可信通知回调；仅发送事实，持久化由Actor原有提交泵完成。
pub struct ResourceObserver {
    pub(crate) client: crate::coordinator::ActorClient,
    pub(crate) run: crate::Id,
}
#[composition_compat::component_interface(
    namespace = "agent",
    name = "resource_observer",
    version = 1
)]
impl ResourceObserver {
    /// 状态必须属于冻结Run，普通回调没有选择其他会话的能力。
    pub async fn changed(
        &self,
        revision: u64,
        active: bool,
        status: Status,
    ) -> composition_compat::Result<()> {
        if status.owner.run != self.run {
            return Err(composition_compat::Error::InvalidOperation(
                "资源通知主体无效".into(),
            ));
        }
        self.client
            .tx
            .send(crate::coordinator::Input::Worker(
                crate::runner::WorkerEvent::ResourceNotice {
                    run: self.run,
                    revision,
                    active,
                },
            ))
            .await
            .map_err(|_| composition_compat::Error::Closed)?;
        let (reply, _done) = tokio::sync::oneshot::channel();
        self.client
            .tx
            .send(crate::coordinator::Input::Worker(
                crate::runner::WorkerEvent::ResourceRecord {
                    status: Box::new(status),
                    reply,
                },
            ))
            .await
            .map_err(|_| composition_compat::Error::Closed)
    }
}
/// 按真实调用Scope导出通知能力。
pub(super) fn observer(
    client: crate::coordinator::ActorClient,
    run: crate::Id,
    executor: &LocalExecutor,
    owner: GuestContext,
) -> composition_compat::Result<ObjectRef<ResourceObserver>> {
    ObjectRef::new(
        Rc::new(ResourceObserver { client, run }).export(executor, owner)?,
    )
}
