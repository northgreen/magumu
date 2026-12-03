//! 可注入拥有型管道的真实 DLL 服务端，供本地协议验收复用。
use magumu_acp_protocol::ByteTransport;
use magumu_orchestration::module_capabilities::coordinator::{
    self, CoordinatorClient,
};
use magumu_orchestration::{Client, Result};
/// 在原 Application 中消费管道，结束后关闭连接及独立模块。
pub async fn serve<R, W>(
    client: Client,
    workspace: std::path::PathBuf,
    role: String,
    model: String,
    streams: (R, W),
    module: crate::ModuleLocation,
) -> Result<std::path::PathBuf>
where
    R: tokio::io::AsyncRead + 'static,
    W: tokio::io::AsyncWrite + 'static,
{
    let app = client.application();
    magumu_orchestration::module_capabilities::attachments::install(
        &app,
        magumu_orchestration::AttachmentStore::user()?,
    )
    .await
    .map_err(foreign)?;
    coordinator::install(&app, client).await.map_err(foreign)?;
    let scope = app
        .scope_root(
            "acp-coordinator",
            vec!["agent.module_coordinator/v1".into()],
        )
        .await
        .map_err(foreign)?;
    let coordinator = CoordinatorClient::new(
        scope
            .require("agent.module_coordinator/v1")
            .await
            .map_err(foreign)?,
        scope.context(),
    )
    .map_err(foreign)?;
    let session = coordinator.open().await.map_err(foreign)?;
    let loaded = crate::loader::Loaded::open(&app, &module).await?;
    let image = loaded.image_path().expect("isolated image").to_owned();
    let endpoint = crate::endpoint::Endpoint::streams(
        &app,
        Box::pin(streams.0),
        Box::pin(streams.1),
    );
    let result = loaded
        .client
        .serve(
            loaded.transport(endpoint.clone())?,
            session,
            workspace.into(),
            role,
            model,
        )
        .await
        .map_err(foreign)?;
    let closed = endpoint.close().await;
    let unloaded = loaded.close().await;
    let scoped = scope.close().await.map_err(foreign);
    result.and(closed).and(unloaded).and(scoped).map(|()| image)
}
fn foreign(error: impl std::fmt::Display) -> magumu_orchestration::Error {
    magumu_orchestration::Error::Protocol(error.to_string())
}
