//! Run 生命周期桥接；提醒作为普通数据在模型轮次安全边界追加。
use super::*;
use crate::{
    Application, Error, Result,
    runner::{Worker, WorkerEvent},
};
use std::{cell::RefCell, rc::Rc, sync::Arc};

pub(crate) async fn install(application: &Application, mut config: ResourceSettings) -> Result<()> {
    config.validate()?;
    let roots = config.shared_roots.clone();
    config.shared_roots = tokio::task::spawn_blocking(move || sensor::canonical_roots(&roots))
        .await
        .map_err(|_| Error::Interrupted)?
        .map_err(|_| Error::Configuration("resources.shared_roots含不可访问目录".into()))?;
    if application.interfaces().describe(INTERFACE).is_ok() {
        return Ok(());
    }
    application
        .install::<ResourceBudget>(ResourceBudgetInputs {
            state: Rc::new(RefCell::new(ledger::Ledger::new(config))),
            sampling: Arc::new(tokio::sync::Mutex::new(())),
            executor: application.executor(),
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(super) async fn bound(
    application: &Application,
    run: crate::Id,
) -> Result<(composition_host::Scope, ResourceScopeClient)> {
    let scope = application
        .scope("resource-call", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let client = ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
    let bound = client.bind(run).await.map_err(bridge)?.map_err(failure)?;
    let client = ResourceScopeClient::new(bound.object, scope.context()).map_err(bridge)?;
    Ok((scope, client))
}
pub(super) fn failure(error: ResourceError) -> Error {
    Error::Resource(error)
}
/// 内置进程工具登记真实spawn回执；独立Tools测试未装配资源能力时跳过。
pub(crate) async fn child(application: &Application, run: crate::Id, pid: u32) -> Result<()> {
    if application.interfaces().describe(INTERFACE).is_err() {
        return Ok(());
    }
    let scope = application
        .scope("resource-child", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let client = ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
    let result = client.child(run, pid).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
/// 锁后准入读取已缓存事实，目录扫描由独立监控驱动。
pub(crate) async fn admit(application: &Application, run: crate::Id) -> Result<()> {
    let (scope, client) = bound(application, run).await?;
    let result = client.admit().await.map_err(bridge)?.map_err(failure);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
/// 执行与监控同属真实 Run；停止后等待采样完成，再释放预留。
pub(crate) async fn run(worker: &Worker) -> Result<()> {
    let application = worker.client.application();
    let scope = application
        .scope("resource-run", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let admin = ResourceBudgetClient::new(object, scope.context()).map_err(bridge)?;
    let owner = Owner {
        project: worker.resource_project.clone(),
        workspace: worker.agent.workspace.clone().into(),
        agent: worker.agent.id,
        task: worker.task,
        run: worker.run,
        lease: worker.resource_lease,
    };
    let bound = admin.open(owner).await.map_err(bridge)?.map_err(failure)?;
    let monitor_client =
        ResourceScopeClient::new(bound.object.clone(), scope.context()).map_err(bridge)?;
    let client = ResourceScopeClient::new(bound.object, scope.context()).map_err(bridge)?;
    checkpoint(
        &worker.client,
        client.status().await.map_err(bridge)?.map_err(failure)?,
    )
    .await?;
    let stop = tokio_util::sync::CancellationToken::new();
    let monitor = tokio::task::spawn_local(monitor(
        worker.client.clone(),
        worker.run,
        monitor_client,
        stop.clone(),
    ));
    let result = worker.loop_run().await;
    stop.cancel();
    let monitored = monitor.await.map_err(|_| Error::Interrupted)?;
    let released = client.release().await.map_err(bridge)?.map_err(failure);
    if let Ok(status) = &released {
        checkpoint(&worker.client, status.clone()).await?;
    }
    let closed = scope.close().await.map_err(bridge);
    result.and(monitored).and(released.map(|_| ())).and(closed)
}
async fn monitor(
    client: crate::Client,
    run: crate::Id,
    resource: ResourceScopeClient,
    stop: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            _ = interval.tick() => {}
        }
        resource.sample().await.map_err(bridge)?;
        if let Some((revision, active)) = resource.poll_alert().await.map_err(bridge)? {
            client
                .tx
                .send(crate::coordinator::Input::Worker(
                    WorkerEvent::ResourceNotice {
                        run,
                        revision,
                        active,
                    },
                ))
                .await
                .map_err(|_| Error::Interrupted)?;
            checkpoint(
                &client,
                resource.status().await.map_err(bridge)?.map_err(failure)?,
            )
            .await?;
        }
    }
}
/// 请求和扩容确认等待既有Journal检查点，模型仅在持久确认后取得成功结果。
pub(super) async fn checkpoint(client: &crate::Client, status: Status) -> Result<()> {
    let (reply, done) = tokio::sync::oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::Worker(
            WorkerEvent::ResourceRecord { status, reply },
        ))
        .await
        .map_err(|_| Error::Interrupted)?;
    done.await.map_err(|_| Error::Interrupted)?
}
/// 模型请求构造前取一次告警数据，保留原 system 前缀及在途 HTTP。
pub(crate) async fn boundary(worker: &Worker) -> Result<()> {
    let (scope, client) = bound(&worker.client.application(), worker.run).await?;
    if let Some((revision, active)) = client.poll_alert().await.map_err(bridge)? {
        worker
            .send(WorkerEvent::ResourceNotice {
                run: worker.run,
                revision,
                active,
            })
            .await?;
    }
    let reminder = client.take_reminder().await.map_err(bridge)?;
    if let Some(text) = reminder {
        worker
            .send(WorkerEvent::Messages {
                run: worker.run,
                messages: vec![crate::Message::text("user", text)],
            })
            .await?;
    }
    scope.close().await.map_err(bridge)
}
