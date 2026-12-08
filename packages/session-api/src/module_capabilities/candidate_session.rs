//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::component_interface;

use crate::capability::Definition;
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的CandidateSession真实操作。
pub trait CandidateSessionBackend {
    /// 委托受管操作 register。
    fn register(
        &self,
        definition: Definition,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<u64>>>;
    /// 委托受管操作 revoke。
    fn revoke(
        &self,
        name: String,
    ) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
    /// 委托受管操作 close。
    fn close(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>>;
}
/// 只持有后端委托的CandidateSession公开合同。
pub struct CandidateSession {
    backend: Rc<dyn CandidateSessionBackend>,
}
impl CandidateSession {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CandidateSessionBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_candidate_session",
    version = 1,
    portable
)]
impl CandidateSession {
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        definition: Definition,
    ) -> composition_compat::Result<Result<u64>> {
        self.backend.register(definition).await
    }
    /// 经真实后端执行 revoke。
    pub async fn revoke(&self, name: String) -> composition_compat::Result<()> {
        self.backend.revoke(name).await
    }
    /// 经真实后端执行 close。
    pub async fn close(&self) -> composition_compat::Result<()> {
        self.backend.close().await
    }
}
