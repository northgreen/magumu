//! 工具检查受管实现：冻结目录后通过 Actor 读取当前主体。
use crate::coordinator::ActorClient;
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};
use magumu_session_api::tool_inspection::{
    ToolInspection, ToolInspectionRequest,
};

/// 可信用户专用工具检查合同。
pub const INTERFACE: &str = "agent.tool_inspection/v1";

/// 仅持有既有 Actor 客户端的检查组件。
#[derive(composition_host::Component)]
pub struct ToolInspectionService {
    #[input]
    client: ActorClient,
}

#[component_interface(
    namespace = "agent",
    name = "tool_inspection",
    version = 1
)]
impl ToolInspectionService {
    /// 读取权威目录并按真实执行主体过滤。
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        input: ToolInspectionRequest,
    ) -> composition_compat::Result<Result<ToolInspection>> {
        Ok(self.client.raw_tool_inspection(input).await)
    }
}

/// 返回只读工具检查合同。
pub fn contract() -> Contract {
    ToolInspectionService::contract()
}

pub(crate) async fn install(
    application: &Application,
    client: ActorClient,
) -> Result<()> {
    application
        .install::<ToolInspectionService>(ToolInspectionServiceInputs {
            client,
        })
        .await
        .map_err(|error| Error::Protocol(format!("工具检视：{error}")))?;
    Ok(())
}
