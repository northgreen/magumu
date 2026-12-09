//! 角色检查经受管组件转交 Actor 单次读取。
use crate::coordinator::ActorClient;
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};
use magumu_session_api::role_inspection::{
    RoleInspection, RoleInspectionRequest,
};

/// 可信用户专用角色检查合同。
pub const INTERFACE: &str = "agent.role_inspection/v1";

/// 仅持有既有 Actor 客户端的检查组件。
#[derive(composition_host::Component)]
pub struct RoleInspectionService {
    #[input]
    client: ActorClient,
}

#[component_interface(
    namespace = "agent",
    name = "role_inspection",
    version = 1
)]
impl RoleInspectionService {
    /// 在 Actor 内冻结角色图和当前主体。
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        input: RoleInspectionRequest,
    ) -> composition_compat::Result<Result<RoleInspection>> {
        Ok(self.client.raw_role_inspection(input).await)
    }
}

/// 返回角色检查合同。
pub fn contract() -> Contract {
    RoleInspectionService::contract()
}

pub(crate) async fn install(
    application: &Application,
    client: ActorClient,
) -> Result<()> {
    application
        .install::<RoleInspectionService>(RoleInspectionServiceInputs {
            client,
        })
        .await
        .map_err(|error| Error::Protocol(format!("角色检视：{error}")))?;
    Ok(())
}
