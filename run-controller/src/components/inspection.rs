//! 可信用户的只读上下文检视能力，不授予普通扩展或模型工具。
use crate::coordinator::ActorClient as Client;
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};

/// 受限检视接口；包含完整系统规则和会话正文。
pub const INTERFACE: &str = "agent.context_inspection/v1";
/// 无状态检视组件；Actor只冻结输入，异步投影不阻塞其事件循环。
#[derive(composition_host::Component)]
pub struct InspectionService {
    /// 当前应用安装的投影策略，不持有第二套ContextBuilder状态。
    #[inject]
    projector: super::context::ContextServiceClient,
    /// Actor只读输入通道；不启动新的Actor、Application或运行时。
    #[input]
    client: Client,
}
#[component_interface(
    namespace = "agent",
    name = "context_inspection",
    version = 1
)]
impl InspectionService {
    /// 返回同一上下文组件的只读候选；不生成、压缩、分配ID或提交投影。
    /// 状态变化会重新冻结最多三次，仍不稳定时返回InvalidTransition。
    pub async fn inspect(
        &self,
        caller: GuestContext,
        input: ContextInspectionRequest,
    ) -> composition_compat::Result<Result<ContextInspection>> {
        Ok(crate::inspection::inspect(
            &self.client,
            self.projector.in_context(caller),
            input,
        )
        .await)
    }
}
/// 返回只读检查的固定字段协议。
pub fn contract() -> Contract {
    InspectionService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("上下文检视组件：{error}"))
}
pub(crate) async fn install(
    application: &Application,
    client: Client,
) -> Result<()> {
    application
        .install::<InspectionService>(InspectionServiceInputs { client })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn inspect(
    client: &Client,
    input: ContextInspectionRequest,
) -> Result<ContextInspection> {
    client.wait_ready().await?;
    let app = client.application();
    let scope = app
        .scope("context.inspect", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let inspector = InspectionServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        inspector.inspect(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
