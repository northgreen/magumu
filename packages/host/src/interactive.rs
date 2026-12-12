//! 交互应用将 core 协调器绑定专用线程；业务根继续留在调用方 LocalSet。
use crate::{Application, ExecutionSettings};
use composition_compat::{Error, Result, WorkerPool, WorkerSettings};
use composition_core::Runtime;
use std::{cell::RefCell, rc::Rc, thread::ThreadId};

impl Application {
    /// 创建交互应用；core 在 magumu-core 专用线程运行，业务宿主留在当前 LocalSet。
    ///
    /// UI 通过 ui_domain 独立装配。构造只建立执行域，随后仍须调用 start。
    /// 取消等待由拥有型启动任务继续负责关闭和 join，普通 new 保留原本地运行语义。
    pub async fn new_interactive() -> Result<Self> {
        Self::with_interactive_execution_settings(ExecutionSettings::default())
            .await
    }

    /// 使用指定初始计算预算建立专用 core 域；业务工作池仍由 configure_execution 配置。
    pub async fn with_interactive_execution_settings(
        settings: ExecutionSettings,
    ) -> Result<Self> {
        settings.validate()?;
        let (send, receive) = tokio::sync::oneshot::channel();
        let (accepted, accepting) = tokio::sync::oneshot::channel();
        let slot = Rc::new(RefCell::new(None));
        let delivery = slot.clone();
        let task = tokio::task::spawn_local(async move {
            match create(settings).await {
                Ok(application) => *delivery.borrow_mut() = Some(application),
                Err(error) => {
                    let _ = send.send(Err(error));
                    return;
                }
            }
            let _ = send.send(Ok(()));
            if accepting.await.is_err() {
                let abandoned = delivery.borrow_mut().take();
                if let Some(application) = abandoned
                    && application.shutdown().await.is_err()
                {
                    // 故障池与其线程所有权留存；取消观察不能触发强制释放。
                    std::mem::forget(application);
                }
            }
        });
        match receive.await {
            Ok(result) => result?,
            Err(_) => {
                task.await
                    .map_err(|error| Error::Panicked(error.to_string()))?;
                return Err(Error::Closed);
            }
        }
        // 只发送就绪信号；真正所有权在无 await 的交接段取走，取消不会丢掉池。
        let application = slot.borrow_mut().take().ok_or(Error::Closed)?;
        let _ = accepted.send(());
        Ok(application)
    }

    /// 专用 core 域的真实线程身份；普通本地应用返回 None。
    pub fn control_thread_id(&self) -> Option<ThreadId> {
        self.0.control_thread
    }
}

async fn create(settings: ExecutionSettings) -> Result<Application> {
    let (mut pool, runtime) = WorkerPool::start_initialized(
        WorkerSettings {
            workers: 1,
            queue_capacity: settings.queue_capacity,
            max_waiters: settings.max_waiters,
            max_payload_bytes: settings.max_payload_bytes,
        },
        "magumu-core",
        |_| Ok(Runtime::new_local()),
        || {},
    )
    .await?;
    let mut application =
        match Application::with_runtime(settings, || runtime.clone()) {
            Ok(application) => application,
            Err(error) => {
                if let Err(cleanup) = runtime.shutdown().await {
                    std::mem::forget(pool);
                    return Err(cleanup.into());
                }
                if let Err(cleanup) = pool.close().await {
                    std::mem::forget(pool);
                    return Err(cleanup);
                }
                return Err(error);
            }
        };
    let host = Rc::get_mut(&mut application.0).expect("新应用尚未签发共享视图");
    host.control_thread =
        Some(pool.domains().next().expect("core有唯一域").thread_id());
    *host.control_pool.get_mut() = Some(pool);
    Ok(application)
}
