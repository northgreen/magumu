//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use composition_compat::component_interface;

use crate::network_audit::{Direction, Failure, Outcome, Progress, Start};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
use std::result::Result;

/// 宿主提供的AuditSession真实操作。
pub trait AuditSessionBackend {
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
    /// 委托受管操作 close。
    fn close(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的AuditSession公开合同。
pub struct AuditSession {
    backend: Rc<dyn AuditSessionBackend>,
}
impl AuditSession {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn AuditSessionBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_audit_session",
    version = 1,
    portable
)]
impl AuditSession {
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
    /// 经真实后端执行 close。
    pub async fn close(&self) -> composition_compat::Result<()> {
        self.backend.close().await
    }
}
