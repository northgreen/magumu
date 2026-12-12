//! 应用拥有完整配置事务；观察者取消只释放等待，提交和回滚持续推进。
use crate::{Application, ExecutionSettings, compute::ComputePool};
use composition_compat::{Error, Result, WorkerPool, WorkerSettings};

pub(crate) struct Transaction {
    settings: ExecutionSettings,
    task: tokio::task::JoinHandle<Result<()>>,
}

pub(crate) async fn configure(
    application: &Application,
    settings: ExecutionSettings,
) -> Result<()> {
    application.ensure_owner()?;
    settings.validate()?;
    application.root()?;
    if application.0.cancellation.is_cancelled() {
        return Err(Error::Closed);
    }
    let mut transaction = application.0.execution_transaction.lock().await;
    if let Some(pending) = transaction.as_ref() {
        if pending.settings != settings {
            return Err(Error::InvalidDefinition(
                "执行预算配置事务正在进行".into(),
            ));
        }
    } else {
        let application = application.clone();
        let candidate = settings.clone();
        *transaction = Some(Transaction {
            settings,
            task: tokio::task::spawn_local(async move {
                apply(&application, candidate).await
            }),
        });
    }
    let result = observe(transaction.as_mut().expect("配置事务已登记")).await;
    transaction.take();
    result
}

async fn observe(transaction: &mut Transaction) -> Result<()> {
    (&mut transaction.task)
        .await
        .map_err(|error| Error::Panicked(error.to_string()))?
}

/// 关闭先取消根，再接管事务；协作取消是预期结果，其余错误保留。
pub(crate) async fn finish(application: &Application) -> Result<()> {
    let mut transaction = application.0.execution_transaction.lock().await;
    let Some(pending) = transaction.as_mut() else {
        return Ok(());
    };
    let result = observe(pending).await;
    transaction.take();
    match result {
        Err(Error::Closed) => Ok(()),
        result => result,
    }
}

async fn ensure_live(application: &Application) -> Result<()> {
    if application.0.cancellation.is_cancelled() || application.0.closing.get()
    {
        return Err(Error::Closed);
    }
    application.root()?.validate_installed().await
}

async fn apply(
    application: &Application,
    settings: ExecutionSettings,
) -> Result<()> {
    let _startup = application.0.startup.lock().await;
    ensure_live(application).await?;
    if let Some(current) = application.0.execution_settings.borrow().as_ref() {
        return if current == &settings {
            Ok(())
        } else {
            Err(Error::InvalidDefinition("执行预算已经配置".into()))
        };
    }
    let compute = ComputePool::new(
        settings.cpu_concurrency,
        settings.queue_capacity,
        settings.max_waiters,
        settings.max_payload_bytes,
    )?;
    let mut workers = application.0.workers.lock().await;
    if workers.is_some() {
        return Err(Error::InvalidDefinition("执行域候选仍待清理".into()));
    }
    *workers = Some(
        WorkerPool::start(WorkerSettings {
            workers: settings.workers,
            queue_capacity: settings.queue_capacity,
            max_waiters: settings.max_waiters,
            max_payload_bytes: settings.max_payload_bytes,
        })
        .await?,
    );
    let result = prepare_commit(application).await;
    if let Err(error) = result {
        workers.as_mut().expect("执行池候选已登记").close().await?;
        workers.take();
        return Err(error);
    }
    // 整个事务只有这一同步提交点；观察者Drop无法截断中间阶段。
    let domains = Some(
        workers
            .as_ref()
            .expect("执行池候选已登记")
            .domains()
            .cloned()
            .collect(),
    );
    *application.0.execution.lock().expect("执行配置锁") =
        crate::ExecutionState { compute, domains };
    *application.0.execution_settings.borrow_mut() = Some(settings);
    Ok(())
}

async fn prepare_commit(application: &Application) -> Result<()> {
    ensure_live(application).await?;
    application.compute().close().await?;
    ensure_live(application).await
}
