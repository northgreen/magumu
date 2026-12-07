//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use super::tools::{Ticket, ToolCallback};
use crate::*;
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, ServiceRef};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的ToolSession真实操作。
pub trait ToolSessionBackend {
    /// 委托受管操作 register。
    fn register(
        &self,
        context: CallContext,
        spec: crate::ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Ticket>>>;
    /// 委托受管操作 close。
    fn close(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
}
/// 只持有后端委托的ToolSession公开合同。
pub struct ToolSession {
    backend: Rc<dyn ToolSessionBackend>,
}
impl ToolSession {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ToolSessionBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_tool_session",
    version = 1,
    portable
)]
impl ToolSession {
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        context: CallContext,
        spec: crate::ToolSpec,
        callback: ServiceRef<ToolCallback>,
    ) -> composition_compat::Result<Result<Ticket>> {
        self.backend.register(context, spec, callback).await
    }
    /// 经真实后端执行 close。
    pub async fn close(&self) -> composition_compat::Result<Result<()>> {
        self.backend.close().await
    }
}
