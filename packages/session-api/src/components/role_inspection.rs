//! 可信用户的只读角色检查受管合同。
use crate::role_inspection::{RoleInspection, RoleInspectionRequest};
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 独立角色检查接口。
pub const INTERFACE: &str = "agent.role_inspection/v1";

/// 返回角色检查合同。
pub fn contract() -> Contract {
    RoleInspectionService::contract()
}

/// 宿主持有的只读后端。
pub trait RoleInspectionServiceBackend {
    /// 获取当前角色合成报告。
    fn inspect(
        &self,
        caller: GuestContext,
        input: RoleInspectionRequest,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<crate::Result<RoleInspection>>,
    >;
}

/// 仅持有后端委托的公开组件。
pub struct RoleInspectionService {
    backend: Rc<dyn RoleInspectionServiceBackend>,
}
impl RoleInspectionService {
    /// 绑定真实宿主。
    pub fn new(backend: Rc<dyn RoleInspectionServiceBackend>) -> Self {
        Self { backend }
    }
}

/// 经同一应用的受管 Scope 查询冻结角色。
pub(crate) async fn inspect(
    client: &crate::Client,
    input: RoleInspectionRequest,
) -> crate::Result<RoleInspection> {
    client.wait_ready().await?;
    let bridge = |error| crate::Error::Protocol(format!("角色检视：{error}"));
    let app = client.application();
    let scope = app
        .scope("roles.inspect", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let inspector =
            RoleInspectionServiceClient::new(object, scope.context())
                .map_err(bridge)?;
        inspector.inspect(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

#[component_interface(
    namespace = "agent",
    name = "role_inspection",
    version = 1
)]
impl RoleInspectionService {
    /// 读取同一修订的角色声明和有效值。
    pub async fn inspect(
        &self,
        caller: GuestContext,
        input: RoleInspectionRequest,
    ) -> composition_compat::Result<crate::Result<RoleInspection>> {
        self.backend.inspect(caller, input).await
    }
}
