//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
pub use super::audit_session::{AuditSession, AuditSessionClient};
use crate::network_audit::{
    CaptureMode, Direction, Failure, Outcome, Progress, Purpose, Start,
};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
use std::result::Result;

/// 宿主提供的Audit真实操作。
pub trait AuditBackend {
    /// 委托受管操作 open。
    fn open(
        &self,
        context: CallContext,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<CallEffect<ServiceRef<AuditSession>>>,
    >;
    /// 委托受管操作 begin。
    fn begin(
        &self,
        start: Start,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<u64, Failure>>>;
    /// 委托受管操作 finish。
    fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<(), Failure>>>;
    /// 委托受管操作 capture_mode。
    fn capture_mode(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<CaptureMode>>;
    /// 委托受管操作 captures。
    fn captures(
        &self,
        purpose: Purpose,
    ) -> LocalBoxFuture<'_, composition_compat::Result<bool>>;
    /// 委托受管操作 register_secret。
    fn register_secret(
        &self,
        secret: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<(), Failure>>>;
    /// 委托受管操作 capture。
    fn capture(
        &self,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<(), Failure>>>;
    /// 委托受管操作 capture_stream。
    fn capture_stream(
        &self,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<(), Failure>>>;
    /// 委托受管操作 content_gap。
    fn content_gap(
        &self,
        id: u64,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<(), Failure>>>;
}
/// 只持有后端委托的Audit公开合同。
pub struct Audit {
    backend: Rc<dyn AuditBackend>,
}
impl Audit {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn AuditBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_audit",
    version = 1,
    portable
)]
impl Audit {
    /// 经真实后端执行 open。
    pub async fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<AuditSession>>> {
        self.backend.open(context).await
    }
    /// 经真实后端执行 begin。
    pub async fn begin(
        &self,
        start: Start,
    ) -> composition_compat::Result<Result<u64, Failure>> {
        self.backend.begin(start).await
    }
    /// 经真实后端执行 finish。
    pub async fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.backend.finish(id, outcome, progress).await
    }
    /// 经真实后端执行 capture_mode。
    pub async fn capture_mode(
        &self,
    ) -> composition_compat::Result<CaptureMode> {
        self.backend.capture_mode().await
    }
    /// 经真实后端执行 captures。
    pub async fn captures(
        &self,
        purpose: Purpose,
    ) -> composition_compat::Result<bool> {
        self.backend.captures(purpose).await
    }
    /// 经真实后端执行 register_secret。
    pub async fn register_secret(
        &self,
        secret: String,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.backend.register_secret(secret).await
    }
    /// 经真实后端执行 capture。
    pub async fn capture(
        &self,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.backend.capture(id, direction, bytes).await
    }
    /// 经真实后端执行 capture_stream。
    pub async fn capture_stream(
        &self,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.backend.capture_stream(id, frames).await
    }
    /// 经真实后端执行 content_gap。
    pub async fn content_gap(
        &self,
        id: u64,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.backend.content_gap(id).await
    }
}
