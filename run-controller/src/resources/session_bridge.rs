//! 长期进程的可信宿主桥；每次调用通过同一应用的core接口。
use super::bridge;
use super::session_processes::{INTERFACE, SessionProcessesClient};
use crate::{Application, Result};

async fn client(
    application: &Application,
) -> Result<Option<(composition_host::Scope, SessionProcessesClient)>> {
    if application.interfaces().describe(INTERFACE).is_err() {
        return Ok(None);
    }
    let scope = application
        .scope("session-process", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        SessionProcessesClient::new(object, scope.context()).map_err(bridge)
    }
    .await;
    match result {
        Ok(client) => Ok(Some((scope, client))),
        Err(error) => {
            scope.close().await.map_err(bridge)?;
            Err(error)
        }
    }
}

pub(crate) async fn child(
    application: &Application,
    owner: String,
    pid: u32,
) -> Result<Option<u64>> {
    let Some((scope, client)) = client(application).await? else {
        return Ok(None);
    };
    let result = client.child(owner, pid).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and_then(|birth| closed.map(|_| Some(birth)))
}

pub(crate) async fn finish(
    application: &Application,
    owner: String,
    pid: u32,
    birth: u64,
    cpu: Option<u64>,
) -> Result<()> {
    let Some((scope, client)) = client(application).await? else {
        return Ok(());
    };
    let result = client.finish(owner, pid, birth, cpu).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}

pub(crate) async fn associate(
    application: &Application,
    owner: String,
    run: crate::Id,
) -> Result<()> {
    let Some((scope, client)) = client(application).await? else {
        return Ok(());
    };
    let result = client.associate(owner, run).await.map_err(bridge);
    let closed = scope.close().await.map_err(bridge);
    result.and(closed)
}
