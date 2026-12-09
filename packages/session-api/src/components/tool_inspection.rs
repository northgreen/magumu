//! 可信用户的只读工具检查受管合同。
use crate::tool_inspection::{ToolInspection, ToolInspectionRequest};
use composition_compat::{
    Contract, ExportObject, GuestContext, component_interface,
};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 独立工具检查接口。
pub const INTERFACE: &str = "agent.tool_inspection/v1";

/// 返回工具检查的固定字段协议。
pub fn contract() -> Contract {
    ToolInspectionService::contract()
}

/// 宿主持有的只读后端。
pub trait ToolInspectionServiceBackend {
    /// 获取当前工具及组目录。
    fn inspect(
        &self,
        caller: GuestContext,
        input: ToolInspectionRequest,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<crate::Result<ToolInspection>>,
    >;
}

/// 仅持有后端委托的公开组件。
pub struct ToolInspectionService {
    backend: Rc<dyn ToolInspectionServiceBackend>,
}
impl ToolInspectionService {
    /// 绑定真实宿主。
    pub fn new(backend: Rc<dyn ToolInspectionServiceBackend>) -> Self {
        Self { backend }
    }
}

/// 通过同一应用的受管 Scope 查询工具目录。
pub(crate) async fn inspect(
    client: &crate::Client,
    input: ToolInspectionRequest,
) -> crate::Result<ToolInspection> {
    client.wait_ready().await?;
    let bridge = |error| crate::Error::Protocol(format!("工具检视：{error}"));
    let app = client.application();
    let scope = app
        .scope("tools.inspect", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let inspector =
            ToolInspectionServiceClient::new(object, scope.context())
                .map_err(bridge)?;
        inspector.inspect(input).await.map_err(bridge)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}

#[component_interface(
    namespace = "agent",
    name = "tool_inspection",
    version = 1
)]
impl ToolInspectionService {
    /// 读取冻结目录，参数级执行策略留待真实调用求值。
    pub async fn inspect(
        &self,
        caller: GuestContext,
        input: ToolInspectionRequest,
    ) -> composition_compat::Result<crate::Result<ToolInspection>> {
        self.backend.inspect(caller, input).await
    }
}
