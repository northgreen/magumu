//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
pub use super::coordinator_session::{
    CoordinatorSession, CoordinatorSessionClient,
};
use crate::*;
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的Coordinator真实操作。
pub trait CoordinatorBackend {
    /// 委托受管操作 open。
    fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>>;
    /// 委托受管操作 command。
    fn command(
        &self,
        command: Command,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Id>>>;
    /// 委托受管操作 snapshot。
    fn snapshot(
        &self,
        after: Option<u64>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>>;
    /// 委托受管操作 durable。
    fn durable(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>>;
    /// 委托受管操作 cancel_current。
    fn cancel_current(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的Coordinator公开合同。
pub struct Coordinator {
    backend: Rc<dyn CoordinatorBackend>,
}
impl Coordinator {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CoordinatorBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_coordinator",
    version = 2,
    portable
)]
impl Coordinator {
    /// 经真实后端执行 open。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>>
    {
        self.backend.open(context)
    }
    /// 经真实后端执行 command。
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        self.backend.command(command).await
    }
    /// 经真实后端执行 snapshot。
    pub async fn snapshot(
        &self,
        after: Option<u64>,
    ) -> composition_compat::Result<Result<Snapshot>> {
        self.backend.snapshot(after).await
    }
    /// 经真实后端执行 durable。
    pub async fn durable(
        &self,
    ) -> composition_compat::Result<Result<Snapshot>> {
        self.backend.durable().await
    }
    /// 经真实后端执行 cancel_current。
    pub async fn cancel_current(
        &self,
        agent: Id,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.cancel_current(agent).await
    }
    /// 经真实后端执行 cancelled。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.backend.cancelled().await
    }
}
