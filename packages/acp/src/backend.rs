//! 只为真实外部 Run 装配动态协议与受管进程，没有 Model 适配。
use composition_compat::{
    ExportObject, GuestContext, ObjectRef, portable::ServiceRef,
};
use magumu_acp_protocol::ByteTransport;
use magumu_run_controller::{
    Application, LocalFuture,
    components::{execution, execution_observer::Observer},
};
use magumu_session_api::{ContentBlock, Error, Result};
use std::{collections::BTreeMap, rc::Rc};
struct Backend {
    config: magumu_run_controller::external::ExternalAgent,
    application: Application,
    module: Option<crate::ModuleLocation>,
}
impl execution::AgentProvider for Backend {
    fn execute(
        &self,
        context: GuestContext,
        input: execution::Input,
        observer: ObjectRef<Observer>,
    ) -> LocalFuture<Result<()>> {
        let config = self.config.clone();
        let app = self.application.clone();
        let module = self.module.clone();
        Box::pin(async move {
            let module = module.ok_or_else(|| {
                Error::Configuration("ACP官方模块尚未由宿主登记".into())
            })?;
            let loaded = crate::loader::Loaded::open(&app, &module).await?;
            let result =
                execute(&app, &config, &loaded, context, input, observer).await;
            result.and(loaded.close().await)
        })
    }
}
async fn execute(
    app: &Application,
    config: &magumu_run_controller::external::ExternalAgent,
    loaded: &crate::loader::Loaded,
    context: GuestContext,
    input: execution::Input,
    observer: ObjectRef<Observer>,
) -> Result<()> {
    let images = read_images(app, &context, &input.blocks).await?;
    let endpoint =
        crate::endpoint::Endpoint::spawn(app, config, &input).await?;
    let result = async {
        let transport = loaded.transport(endpoint.clone())?;
        let observer =
            ServiceRef::new(observer.object.into()).map_err(foreign)?;
        let scope = app
            .scope_in(&context, "acp-execution", vec![])
            .await
            .map_err(foreign)?;
        let result = loaded
            .client
            .in_context(scope.context())
            .execute(transport, public_input(input), observer, images)
            .await
            .map_err(foreign)
            .and_then(|result| result);
        let closed = scope.close().await.map_err(foreign);
        result.and(closed)
    }
    .await;
    let closed = endpoint.close().await;
    result.and(closed)
}

fn public_input(
    input: execution::Input,
) -> magumu_session_api::components::execution::Input {
    magumu_session_api::components::execution::Input {
        backend: input.backend,
        agent: input.agent,
        task: input.task,
        run: input.run,
        lease: input.lease,
        workspace: input.workspace,
        prompt: input.prompt,
        history: input.history,
        blocks: input.blocks,
        guidance: input.guidance,
    }
}

/// 仅从真实 Run 的显式图片引用读取，不另建存储或猜测用户目录。
async fn read_images(
    app: &Application,
    context: &GuestContext,
    blocks: &[ContentBlock],
) -> Result<Vec<composition_compat::Bytes>> {
    use magumu_run_controller::module_capabilities::attachments::{
        Attachments, AttachmentsClient,
    };
    let name = Attachments::contract().interface.key();
    let scope = app
        .scope_in(context, "acp-image-read", vec![name.clone()])
        .await
        .map_err(foreign)?;
    let result = async {
        let client = AttachmentsClient::new(
            scope.require(&name).await.map_err(foreign)?,
            scope.context(),
        )
        .map_err(foreign)?;
        let mut images = Vec::new();
        for block in blocks {
            if let ContentBlock::Image { image } = block {
                images
                    .push(client.read(image.clone()).await.map_err(foreign)??);
            }
        }
        Ok(images)
    }
    .await;
    let closed = scope.close().await.map_err(foreign);
    result.and_then(|images| closed.map(|()| images))
}
/// 只声明受信配置；外部进程与 SDK 在真实 Run 到达时才装配。
pub async fn install(
    app: &Application,
    configs: &BTreeMap<String, magumu_run_controller::external::ExternalAgent>,
) -> Result<()> {
    install_selected(app, configs, None).await
}
/// 生产宿主从官方发布清单传入路径和摘要；本函数不会执行DLL。
pub async fn install_with_module(
    app: &Application,
    configs: &BTreeMap<String, magumu_run_controller::external::ExternalAgent>,
    module: crate::ModuleLocation,
) -> Result<()> {
    install_selected(app, configs, Some(module)).await
}
async fn install_selected(
    app: &Application,
    configs: &BTreeMap<String, magumu_run_controller::external::ExternalAgent>,
    module: Option<crate::ModuleLocation>,
) -> Result<()> {
    // MCP 与 ACP 共享宿主附件域，已有 owner 保留其配置与生命周期。
    let attachments =
        magumu_run_controller::module_capabilities::attachments::Attachments::contract();
    let name = app
        .interfaces()
        .declare_contract(attachments)
        .map_err(foreign)?;
    if app.provider(&name).await.map_err(foreign)?.is_none() {
        magumu_run_controller::module_capabilities::attachments::install(
            app,
            magumu_run_controller::AttachmentStore::user()?,
        )
        .await
        .map_err(foreign)?;
    }
    if configs.is_empty() {
        return Ok(());
    }
    let providers = configs
        .iter()
        .map(|(name, config)| {
            (
                name.clone(),
                Rc::new(Backend {
                    config: config.clone(),
                    application: app.clone(),
                    module: module.clone(),
                }) as Rc<dyn execution::AgentProvider>,
            )
        })
        .collect();
    execution::install(app, providers).await
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Protocol(error.to_string())
}
