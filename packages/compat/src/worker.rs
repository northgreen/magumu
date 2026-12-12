//! 固定数量的真实线程域；真实对象与线程退出均由池显式回收。
use crate::{
    Error, LocalDispatcher, LocalExecutor, Result, admission::Admission,
};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    thread::{self, JoinHandle, ThreadId},
};
use tokio::sync::{mpsc, oneshot};

/// 固定线程与每域入口限额；该限额约束排队而非执行中的异步处理器。
#[derive(Clone, Copy, Debug)]
pub struct WorkerSettings {
    /// OS线程数量，与组件或Agent数量无关。
    pub workers: usize,
    /// 每域尚未取出的工作项上限。
    pub queue_capacity: usize,
    /// 每域等待排队名额的future上限，零表示立即拒绝。
    pub max_waiters: usize,
    /// 每域排队负载总字节上限；工厂堆捕获通过execute_sized申报。
    pub max_payload_bytes: usize,
}
impl Default for WorkerSettings {
    fn default() -> Self {
        Self {
            workers: thread::available_parallelism()
                .map_or(1, |n| n.get().clamp(1, 4)),
            queue_capacity: 64,
            max_waiters: 64,
            max_payload_bytes: 16 * 1024 * 1024,
        }
    }
}
/// 进程内执行域诊断身份；该身份本身没有授权含义。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DomainId(u64);
impl DomainId {
    /// 返回进程内唯一的诊断编号。
    pub fn get(self) -> u64 {
        self.0
    }
}
/// 可发送域代理；全部真实对象仍在线程内构造和析构。
#[derive(Clone)]
pub struct WorkerDomain {
    id: DomainId,
    thread_id: ThreadId,
    dispatcher: LocalDispatcher,
}
impl WorkerDomain {
    /// 当前域身份。
    pub fn id(&self) -> DomainId {
        self.id
    }
    /// 当前域的真实OS线程身份。
    pub fn thread_id(&self) -> ThreadId {
        self.thread_id
    }
    /// 投递Send工厂；通常交给GuestContext::execute进行受管调用。
    pub fn dispatcher(&self) -> LocalDispatcher {
        self.dispatcher.clone()
    }
}
struct Worker {
    domain: WorkerDomain,
    stop: mpsc::UnboundedSender<oneshot::Sender<Result<()>>>,
    thread: Option<JoinHandle<()>>,
    closing: Option<oneshot::Receiver<Result<()>>>,
    closed: bool,
    joining: Option<tokio::task::JoinHandle<thread::Result<()>>>,
    fault: Option<Error>,
    disconnected: bool,
}
impl Worker {
    async fn close(&mut self) -> Result<()> {
        if let Some(error) = &self.fault {
            return Err(error.clone());
        }
        if !self.closed {
            if self.closing.is_none() {
                let (reply, receive) = oneshot::channel();
                if self.stop.send(reply).is_err() {
                    self.disconnected = true;
                    self.closed = true;
                } else {
                    self.closing = Some(receive);
                }
            }
            if let Some(receive) = self.closing.as_mut() {
                let result = receive.await;
                self.closing = None;
                match result {
                    Ok(result) => {
                        result?;
                    }
                    Err(_) => {
                        self.disconnected = true;
                    }
                }
                self.closed = true;
            }
        }
        if let Some(thread) = self.thread.take() {
            self.joining =
                Some(tokio::task::spawn_blocking(move || thread.join()));
        }
        if let Some(joining) = self.joining.as_mut() {
            self.fault = match joining.await {
                Ok(Ok(())) => None,
                Ok(Err(panic)) => Some(Error::Panicked(panic_message(panic))),
                Err(error) => Some(Error::Panicked(error.to_string())),
            };
            self.joining = None;
        }
        if let Some(error) = &self.fault {
            return Err(error.clone());
        }
        if self.disconnected {
            self.fault = Some(Error::Closed);
            return Err(Error::Closed);
        }
        Ok(())
    }
}
/// 托管固定执行域；先关闭core，再close，最后释放域外代码保活guard。
///
/// close失败时保留线程与guard。遗漏显式close会保留guard，避免活线程
/// 执行已卸载代码；调用者须持有该池直至成功关闭或进程结束。
pub struct WorkerPool {
    workers: Vec<Worker>,
    guards: Vec<Box<dyn Send>>,
}
impl WorkerPool {
    /// 在线程内创建LocalSet与执行器；部分启动失败时回收已启动线程。
    pub async fn start(settings: WorkerSettings) -> Result<Self> {
        Self::start_with(settings, start_worker).await
    }
    /// 启动具名的单线程域，在其 LocalSet 建立执行器后同步初始化。
    ///
    /// 初始化结果必须可发送，本地对象可由该线程的登记表持有。
    /// `on_exit` 在执行器排空后、LocalSet 与线程 TLS 析构前于原线程执行，
    /// 用于释放初始化时安装的线程本地登记。线程由返回池持有直至 close/join。
    /// 宿主须以拥有型启动事务观察此操作，保留取消后的关闭责任。
    pub async fn start_initialized<T: Send + 'static>(
        settings: WorkerSettings,
        name: impl Into<String>,
        initialization: impl FnOnce(LocalExecutor) -> Result<T> + Send + 'static,
        on_exit: impl FnOnce() + Send + 'static,
    ) -> Result<(Self, T)> {
        validate_settings(settings)?;
        if settings.workers != 1 {
            return Err(Error::InvalidDefinition(
                "initialized domain requires exactly one worker".into(),
            ));
        }
        let (worker, initialized) = start_worker_initialized(
            settings,
            Some(name.into()),
            || {},
            on_exit,
            initialization,
        )
        .await?;
        Ok((
            Self {
                workers: vec![worker],
                guards: Vec::new(),
            },
            initialized,
        ))
    }
    async fn start_with<F, Fut>(
        settings: WorkerSettings,
        mut start: F,
    ) -> Result<Self>
    where
        F: FnMut(WorkerSettings) -> Fut,
        Fut: std::future::Future<Output = Result<Worker>>,
    {
        validate_settings(settings)?;
        let mut pool = Self {
            workers: Vec::new(),
            guards: Vec::new(),
        };
        for _ in 0..settings.workers {
            match start(settings).await {
                Ok(worker) => pool.workers.push(worker),
                Err(error) => {
                    pool.close().await?;
                    return Err(error);
                }
            }
        }
        Ok(pool)
    }
    /// 按固定创建顺序枚举域，宿主负责显式亲和分配。
    pub fn domains(&self) -> impl ExactSizeIterator<Item = &WorkerDomain> {
        self.workers.iter().map(|worker| &worker.domain)
    }
    /// 保留最终代码租约，全部线程join并完成TLS析构后才释放。
    pub fn keep_alive(&mut self, guard: impl Send + 'static) {
        self.guards.push(Box::new(guard));
    }
    /// 拒绝残余副作用；成功域显式关闭并join，失败域留待宿主处理。
    ///
    /// 清理失败的FnOnce逆操作沿用ResidualEffects，禁止伪造成功。
    /// close期间宿主应停止新根请求；清理与回调仍可沿既有域推进。
    pub async fn close(&mut self) -> Result<()> {
        // 先核对全部域，避免拆掉失败域清理时仍依赖的空闲域。
        for worker in &self.workers {
            if !worker.closed && worker.closing.is_none() {
                match worker.domain.dispatcher.check_idle().await {
                    Ok(()) | Err(Error::Closed) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let mut failure = None;
        let mut index = 0;
        while index < self.workers.len() {
            if let Err(error) = self.workers[index].close().await {
                failure.get_or_insert(error);
                index += 1;
                continue;
            }
            self.workers.remove(index);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        self.guards.clear();
        Ok(())
    }
}
impl Drop for WorkerPool {
    fn drop(&mut self) {
        if self.workers.is_empty() {
            return;
        }
        // 活线程及TLS可能仍使用模块代码；遗漏close也须保持代码映像。
        for guard in self.guards.drain(..) {
            std::mem::forget(guard);
        }
    }
}
async fn start_worker(settings: WorkerSettings) -> Result<Worker> {
    start_worker_with(settings, || {}, || {}).await
}
async fn start_worker_with(
    settings: WorkerSettings,
    on_start: impl FnOnce() + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
) -> Result<Worker> {
    start_worker_initialized(settings, None, on_start, on_exit, |_| Ok(()))
        .await
        .map(|(worker, ())| worker)
}
async fn start_worker_initialized<T: Send + 'static>(
    settings: WorkerSettings,
    name: Option<String>,
    on_start: impl FnOnce() + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
    initialization: impl FnOnce(LocalExecutor) -> Result<T> + Send + 'static,
) -> Result<(Worker, T)> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = DomainId(
        NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
            id.checked_add(1)
        })
        .expect("worker domain identity exhausted"),
    );
    let (ready, receive) = oneshot::channel();
    let (stop, mut stopping) =
        mpsc::unbounded_channel::<oneshot::Sender<Result<()>>>();
    let thread = thread::Builder::new()
        .name(name.unwrap_or_else(|| format!("compat-{}", id.0)))
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready
                        .send(Err(Error::InvalidOperation(error.to_string())));
                    return;
                }
            };
            let local = tokio::task::LocalSet::new();
            on_start();
            local.block_on(&runtime, async move {
                async move {
                    let executor =
                        LocalExecutor::with_admission(Some(Admission::new(
                            settings.queue_capacity,
                            settings.max_waiters,
                            settings.max_payload_bytes,
                        )));
                    let initialized = match initialization(executor.clone()) {
                        Ok(value) => value,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            if executor.close().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                            return;
                        }
                    };
                    let domain = WorkerDomain {
                        id,
                        thread_id: thread::current().id(),
                        dispatcher: executor.dispatcher(),
                    };
                    if ready.send(Ok((domain, initialized))).is_err() {
                        let _ = executor.close().await;
                        return;
                    }
                    while let Some(reply) = stopping.recv().await {
                        let result = executor.close().await;
                        let closed = result.is_ok();
                        let _ = reply.send(result);
                        if closed {
                            return;
                        }
                    }
                    if executor.close().await.is_ok() {
                        return;
                    }
                    // 宿主遗漏关闭时保持LocalSet及注册资源，而非强制析构假成功。
                    std::future::pending::<()>().await;
                }
                .await;
                on_exit();
            });
        })
        .map_err(|error| Error::InvalidOperation(error.to_string()))?;
    match receive.await {
        Ok(Ok((domain, initialized))) => Ok((
            Worker {
                domain,
                stop,
                thread: Some(thread),
                closing: None,
                closed: false,
                joining: None,
                fault: None,
                disconnected: false,
            },
            initialized,
        )),
        result => {
            match tokio::task::spawn_blocking(move || thread.join()).await {
                Ok(Err(panic)) => {
                    return Err(Error::Panicked(panic_message(panic)));
                }
                Err(error) => return Err(Error::Panicked(error.to_string())),
                Ok(Ok(())) => {}
            }
            match result {
                Ok(Err(error)) => Err(error),
                _ => Err(Error::Closed),
            }
        }
    }
}
fn validate_settings(settings: WorkerSettings) -> Result<()> {
    if settings.workers == 0
        || settings.queue_capacity == 0
        || settings.queue_capacity > tokio::sync::Semaphore::MAX_PERMITS
        || settings.max_waiters > tokio::sync::Semaphore::MAX_PERMITS
        || settings.max_payload_bytes == 0
        || settings.max_payload_bytes > u32::MAX as usize
        || settings.max_payload_bytes > tokio::sync::Semaphore::MAX_PERMITS
    {
        return Err(Error::InvalidDefinition("invalid worker limits".into()));
    }
    Ok(())
}
fn panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = panic.downcast_ref::<&str>() {
        return (*message).into();
    }
    "worker panicked with non-string payload".into()
}
#[cfg(test)]
#[path = "worker_close_tests.rs"]
mod close_tests;
#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
