//! 只为真实外部 Run 装配动态协议与受管进程，没有 Model 适配。
use composition_compat::{ExportObject, GuestContext, ObjectRef, portable::ServiceRef};
use magumu_acp_protocol::ByteTransport;
use magumu_agent::{
    Application, Error, LocalFuture, Result,
    components::{execution, execution_observer::Observer},
};
use std::{collections::BTreeMap, rc::Rc};
struct Backend {
    config: magumu_agent::external::ExternalAgent,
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
            let module =
                module.ok_or_else(|| Error::Configuration("ACP官方模块尚未由宿主登记".into()))?;
            let loaded = crate::loader::Loaded::open(&app, &module).await?;
            let result = execute(&app, &config, &loaded, context, input, observer).await;
            result.and(loaded.close().await)
        })
    }
}
async fn execute(
    app: &Application,
    config: &magumu_agent::external::ExternalAgent,
    loaded: &crate::loader::Loaded,
    context: GuestContext,
    input: execution::Input,
    observer: ObjectRef<Observer>,
) -> Result<()> {
    let store = magumu_agent::AttachmentStore::user()?;
    let images = input
        .blocks
        .iter()
        .filter_map(|block| match block {
            magumu_agent::ContentBlock::Image { image } => {
                Some(store.read(image).map(composition_compat::Bytes))
            }
            _ => None,
        })
        .collect::<Result<Vec<_>>>()?;
    let endpoint = crate::endpoint::Endpoint::spawn(app, config, &input).await?;
    let result = async {
        let transport = loaded.transport(endpoint.clone())?;
        let observer = ServiceRef::new(observer.object.into()).map_err(foreign)?;
        let scope = app
            .scope_in(&context, "acp-execution", vec![])
            .await
            .map_err(foreign)?;
        let result = loaded
            .client
            .in_context(scope.context())
            .execute(transport, input, observer, images)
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
/// 只声明受信配置；外部进程与 SDK 在真实 Run 到达时才装配。
pub async fn install(
    app: &Application,
    configs: &BTreeMap<String, magumu_agent::external::ExternalAgent>,
) -> Result<()> {
    install_selected(app, configs, None).await
}
/// 生产宿主从官方发布清单传入路径和摘要；本函数不会执行DLL。
pub async fn install_with_module(
    app: &Application,
    configs: &BTreeMap<String, magumu_agent::external::ExternalAgent>,
    module: crate::ModuleLocation,
) -> Result<()> {
    install_selected(app, configs, Some(module)).await
}
async fn install_selected(
    app: &Application,
    configs: &BTreeMap<String, magumu_agent::external::ExternalAgent>,
    module: Option<crate::ModuleLocation>,
) -> Result<()> {
    // MCP 与 ACP 共享宿主附件域，已有 owner 保留其配置与生命周期。
    let attachments = magumu_agent::module_capabilities::attachments::Attachments::contract();
    let name = app
        .interfaces()
        .declare_contract(attachments)
        .map_err(foreign)?;
    if app.provider(&name).await.map_err(foreign)?.is_none() {
        magumu_agent::module_capabilities::attachments::install(
            app,
            magumu_agent::AttachmentStore::user()?,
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
