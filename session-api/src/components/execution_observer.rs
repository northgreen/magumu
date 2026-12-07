//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{Data, component_interface};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的Observer真实操作。
pub trait ObserverBackend {
    /// 委托受管操作 subscribe_cancel。
    fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>>;
    /// 委托受管操作 text。
    fn text(
        &self,
        text: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 report。
    fn report(
        &self,
        report: super::execution::Report,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>>;
    /// 委托受管操作 permission。
    fn permission(
        &self,
        id: String,
        kind: String,
        input: Data,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<bool>>>;
    /// 委托受管操作 cancelled。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
    /// 委托受管操作 finish。
    fn finish(&self) -> composition_compat::Result<()>;
}
/// 只持有后端委托的Observer公开合同。
pub struct Observer {
    backend: Rc<dyn ObserverBackend>,
}
impl Observer {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn ObserverBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "execution_observer",
    version = 2,
    portable
)]
impl Observer {
    /// 经真实后端执行 subscribe_cancel。
    pub fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>> {
        self.backend.subscribe_cancel(context, signal)
    }
    /// 经真实后端执行 text。
    pub async fn text(
        &self,
        text: String,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.text(text).await
    }
    /// 经真实后端执行 report。
    pub async fn report(
        &self,
        report: super::execution::Report,
    ) -> composition_compat::Result<Result<()>> {
        self.backend.report(report).await
    }
    /// 经真实后端执行 permission。
    pub async fn permission(
        &self,
        id: String,
        kind: String,
        input: Data,
    ) -> composition_compat::Result<Result<bool>> {
        self.backend.permission(id, kind, input).await
    }
    /// 经真实后端执行 cancelled。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.backend.cancelled().await
    }
    /// 经真实后端执行 finish。
    pub fn finish(&self) -> composition_compat::Result<()> {
        self.backend.finish()
    }
}

use crate::module_capabilities::cancellation::StopSignal;
