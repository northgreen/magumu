//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
pub use super::candidate_session::{CandidateSession, CandidateSessionClient};
use crate::capability::{Definition, service::Candidate};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;

/// 宿主提供的Candidates真实操作。
pub trait CandidatesBackend {
    /// 委托受管操作 open。
    fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CandidateSession>>>;
    /// 委托受管操作 register。
    fn register(
        &self,
        definition: Definition,
    ) -> LocalBoxFuture<'_, composition_compat::Result<crate::Result<u64>>>;
    /// 委托受管操作 snapshot。
    fn snapshot(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Vec<Candidate>>>;
}
/// 只持有后端委托的Candidates公开合同。
pub struct Candidates {
    backend: Rc<dyn CandidatesBackend>,
}
impl Candidates {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn CandidatesBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_candidates",
    version = 1,
    portable
)]
impl Candidates {
    /// 经真实后端执行 open。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CandidateSession>>>
    {
        self.backend.open(context)
    }
    /// 经真实后端执行 register。
    pub async fn register(
        &self,
        definition: Definition,
    ) -> composition_compat::Result<crate::Result<u64>> {
        self.backend.register(definition).await
    }
    /// 经真实后端执行 snapshot。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Candidate>> {
        self.backend.snapshot().await
    }
}
