//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{Contract, GuestContext, component_interface};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 受限检视接口；包含完整系统规则和会话正文。
pub const INTERFACE: &str = "agent.context_inspection/v1";
/// 返回只读检查的固定字段协议。
pub fn contract() -> Contract {
    InspectionService::contract()
}

/// 宿主提供的InspectionService真实操作。
pub trait InspectionServiceBackend {
    /// 委托受管操作 inspect。
    fn inspect(
        &self,
        caller: GuestContext,
        input: ContextInspectionRequest,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<ContextInspection>>>;
}
/// 只持有后端委托的InspectionService公开合同。
pub struct InspectionService {
    backend: Rc<dyn InspectionServiceBackend>,
}
impl InspectionService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn InspectionServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "context_inspection",
    version = 1
)]
impl InspectionService {
    /// 经真实后端执行 inspect。
    pub async fn inspect(
        &self,
        caller: GuestContext,
        input: ContextInspectionRequest,
    ) -> composition_compat::Result<Result<ContextInspection>> {
        self.backend.inspect(caller, input).await
    }
}

use composition_compat::ExportObject;
