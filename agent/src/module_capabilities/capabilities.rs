//! 扩展能力组只登记候选；批准权始终留在可信 Actor 与 Journal。
pub use super::candidate_session::{CandidateSession, CandidateSessionClient};
use crate::capability::{
    Definition,
    service::{Candidate, CapabilityServiceClient},
};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};

/// 原候选目录的可移植代理，没有批准或角色更新方法。
#[derive(composition_host::Component)]
pub struct Candidates {
    #[inject]
    directory: CapabilityServiceClient,
    #[input]
    application: crate::Application,
}
#[component_interface(
    namespace = "agent",
    name = "module_candidates",
    version = 1,
    portable
)]
impl Candidates {
    /// 初始化时取得组件级容器，动态组跨短命管理请求存活。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CandidateSession>>>
    {
        super::candidate_session::open(context, self.application.clone())
    }
    /// 登记候选并保留原 core 清理回执，新增成员仍需可信宿主批准。
    pub async fn register(
        &self,
        definition: Definition,
    ) -> composition_compat::Result<crate::Result<u64>> {
        self.caller()?.register(definition).await
    }
    /// 仅供可信管理 UI 检视的候选原始目录，不能直接发布给模型。
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Candidate>> {
        self.caller()?.snapshot().await
    }
}
impl Candidates {
    fn caller(&self) -> composition_compat::Result<CapabilityServiceClient> {
        let caller = composition_compat::active_context().ok_or_else(|| {
            composition_compat::Error::InvalidOperation(
                "能力候选调用缺少真实 core caller".into(),
            )
        })?;
        Ok(self.directory.in_context(caller))
    }
}
/// 在现有能力目录已装配的 Application 安装有限代理。
pub async fn install(
    application: &crate::Application,
) -> composition_compat::Result<()> {
    application
        .install::<Candidates>(CandidatesInputs {
            application: application.clone(),
        })
        .await?;
    Ok(())
}
