//! 独占 UI 线程；受管工厂沿用根应用的身份、目录和调用上下文。
use crate::{Application, ExecutionHandle, ExecutionState, Host, authority};
use composition_compat::{
    Effect, Error, Loader, LocalExecutor, LocalFuture, Result, Value,
    WorkerDomain, WorkerPool, WorkerSettings,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    thread::ThreadId,
};

/// 可发送的专用 UI 域；真实本地对象只在域内构造。
#[derive(Clone)]
pub struct UiDomain {
    domain: WorkerDomain,
    handle: ExecutionHandle,
    authorities: authority::Registry,
    execution: std::sync::Arc<std::sync::Mutex<ExecutionState>>,
    control_thread: Option<ThreadId>,
}
thread_local! {
    static PUBLICATION: RefCell<Option<composition_core::LocalPublicationDomain>> = const { RefCell::new(None) };
}

pub(crate) struct Transaction {
    task: tokio::task::JoinHandle<Result<UiDomain>>,
}

impl UiDomain {
    /// 专用 UI 线程的真实诊断身份。
    pub fn thread_id(&self) -> ThreadId {
        self.domain.thread_id()
    }

    /// 比较域所属的真实应用身份。
    pub fn belongs_to(&self, application: &Application) -> bool {
        std::sync::Arc::ptr_eq(&self.handle.identity, &application.0.identity)
    }

    /// 在原根上下文中提交可发送工厂；返回值独立拥有并经通道交付。
    ///
    /// 调用者取消等待不会中止已接受的受管操作。
    pub async fn run<F, T>(&self, factory: F) -> Result<T>
    where
        F: FnOnce(Application) -> LocalFuture<Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        if self.handle.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        let domain = self.clone();
        self.handle
            .root
            .execute(self.domain.dispatcher(), move |executor| {
                Box::pin(async move {
                    let application = domain.application(executor);
                    let result = factory(application).await;
                    let _ = send.send(result);
                    Ok(Effect::read(Value::Null))
                })
            })
            .await?;
        receive.await.map_err(|_| Error::Closed)?
    }

    fn application(self, executor: LocalExecutor) -> Application {
        let root_id = self.handle.root.core_owner().identity().fiber;
        let loader =
            Rc::new(Loader::new(executor.clone(), self.handle.interfaces));
        Application(Rc::new(Host {
            authorities: self.authorities,
            identity: self.handle.identity,
            local_view: true,
            ui_pool: tokio::sync::Mutex::new(None),
            control_pool: tokio::sync::Mutex::new(None),
            control_thread: self.control_thread,
            ui_transaction: tokio::sync::Mutex::new(None),
            ui: RefCell::new(None),
            execution_code: RefCell::new(Vec::new()),
            instance_id: self.handle.instance_id,
            started_at: self.handle.started_at,
            cancellation: self.handle.cancellation,
            runtime: self.handle.runtime,
            executor,
            execution: self.execution,
            workers: tokio::sync::Mutex::new(None),
            execution_transaction: tokio::sync::Mutex::new(None),
            execution_settings: RefCell::new(None),
            loader,
            root: RefCell::new(Some((root_id, self.handle.root))),
            closing: Cell::new(false),
            startup: tokio::sync::Mutex::new(()),
        }))
    }
}

impl Application {
    pub(crate) fn ensure_owner(&self) -> Result<()> {
        if self.0.local_view {
            return Err(Error::InvalidOperation(
                "UI应用视图没有根管理权".into(),
            ));
        }
        Ok(())
    }

    /// 获取独占单线程 UI 域；首次创建由根应用持有事务及最终关闭权。
    ///
    /// 可在普通工作池配置前启动；各本地视图读取同一最新执行配置。
    pub async fn ui_domain(&self) -> Result<UiDomain> {
        self.ensure_owner()?;
        self.root()?;
        if self.0.cancellation.is_cancelled() {
            return Err(Error::Closed);
        }
        let mut transaction = self.0.ui_transaction.lock().await;
        if let Some(domain) = self.0.ui.borrow().clone() {
            return Ok(domain);
        }
        if transaction.is_none() {
            let app = self.clone();
            *transaction = Some(Transaction {
                task: tokio::task::spawn_local(
                    async move { create(&app).await },
                ),
            });
        }
        let result = observe(transaction.as_mut().expect("UI事务已登记")).await;
        transaction.take();
        result
    }
}

async fn observe(transaction: &mut Transaction) -> Result<UiDomain> {
    (&mut transaction.task)
        .await
        .map_err(|error| Error::Panicked(error.to_string()))?
}

pub(crate) async fn finish(application: &Application) -> Result<()> {
    let mut transaction = application.0.ui_transaction.lock().await;
    let Some(pending) = transaction.as_mut() else {
        return Ok(());
    };
    let result = observe(pending).await;
    transaction.take();
    match result {
        Ok(_) | Err(Error::Closed) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn create(application: &Application) -> Result<UiDomain> {
    let _startup = application.0.startup.lock().await;
    if application.0.cancellation.is_cancelled() {
        return Err(Error::Closed);
    }
    let settings = application
        .0
        .execution_settings
        .borrow()
        .clone()
        .unwrap_or_default();
    let mut pool = application.0.ui_pool.lock().await;
    if pool.is_some() {
        return Err(Error::InvalidOperation("UI域候选仍待清理".into()));
    }
    let (candidate, ()) = WorkerPool::start_initialized(
        WorkerSettings {
            workers: 1,
            queue_capacity: settings.queue_capacity,
            max_waiters: settings.max_waiters,
            max_payload_bytes: settings.max_payload_bytes,
        },
        "magumu-ui",
        |_| {
            PUBLICATION.with_borrow_mut(|slot| {
                *slot =
                    Some(composition_core::PublicationDomain::install_local());
            });
            Ok(())
        },
        || {
            PUBLICATION.with_borrow_mut(|slot| {
                slot.take();
            });
        },
    )
    .await?;
    *pool = Some(candidate);
    if application.0.cancellation.is_cancelled() {
        pool.as_mut().expect("UI池已登记").close().await?;
        pool.take();
        return Err(Error::Closed);
    }
    let domain = UiDomain {
        domain: pool
            .as_ref()
            .expect("UI池已登记")
            .domains()
            .next()
            .expect("UI池有唯一域")
            .clone(),
        handle: application.execution_handle()?,
        authorities: application.0.authorities.clone(),
        execution: application.0.execution.clone(),
        control_thread: application.0.control_thread,
    };
    *application.0.ui.borrow_mut() = Some(domain.clone());
    Ok(domain)
}

impl Drop for Host {
    fn drop(&mut self) {
        // 只有显式关闭会释放租约；遗漏关闭时计算、活线程及 TLS 仍可能使用代码。
        for guard in self.execution_code.get_mut().drain(..) {
            std::mem::forget(guard);
        }
    }
}
