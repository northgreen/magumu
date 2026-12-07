//! 可移植审计门面；元数据、脱敏、持久化与回执复用 network.audit。
pub use super::audit_session::{AuditSession, AuditSessionClient};
use crate::network_audit::{
    CaptureMode, Direction, Failure, NetworkAuditClient, Outcome, Progress,
    Purpose, Start,
};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};

/// 原 network.audit 的有限公开代理；依赖声明与宿主权限链保持显式。
#[derive(composition_host::Component)]
pub struct Audit {
    #[inject]
    audit: NetworkAuditClient,
    /// 唯一宿主组合根，只用于创建受管审计 scope。
    #[input]
    application: crate::Application,
}
#[component_interface(
    namespace = "agent",
    name = "module_audit",
    version = 1,
    portable
)]
impl Audit {
    /// 组件初始化时建立持久审计容器；原 core 拥有全部回执。
    pub async fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<AuditSession>>> {
        super::audit_session::open(context, self.application.clone()).await
    }
    /// 开始记录；底层 core 回执属于真实 caller，缺席 finish 会标 Interrupted。
    pub async fn begin(
        &self,
        start: Start,
    ) -> composition_compat::Result<Result<u64, Failure>> {
        self.caller()?.begin(start).await
    }
    /// 记录实际传输终态和有界计数，不接收 URL 或任意头值。
    pub async fn finish(
        &self,
        id: u64,
        outcome: Outcome,
        progress: Progress,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.caller()?.finish(id, outcome, progress).await
    }
    /// 查询当前内容采集策略。
    pub async fn capture_mode(
        &self,
    ) -> composition_compat::Result<CaptureMode> {
        self.caller()?.capture_mode().await
    }
    /// 查询显式用途的内容投影授权。
    pub async fn captures(
        &self,
        purpose: Purpose,
    ) -> composition_compat::Result<bool> {
        self.caller()?.captures(purpose).await
    }
    /// 登记本次连接实际使用的凭据，宿主脱敏权威只保存登记。
    pub async fn register_secret(
        &self,
        secret: String,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.caller()?.register_secret(secret).await
    }
    /// 完整 JSON 内容交给宿主有界脱敏；模块自行拆包不会绕过校验。
    pub async fn capture(
        &self,
        id: u64,
        direction: Direction,
        bytes: Vec<u8>,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.caller()?.capture(id, direction, bytes).await
    }
    /// 完整 SSE JSON 帧交给原网络审计重组器。
    pub async fn capture_stream(
        &self,
        id: u64,
        frames: Vec<Vec<u8>>,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.caller()?.capture_stream(id, frames).await
    }
    /// 显式标记内容缺口，无法投影的原文始终留在边缘。
    pub async fn content_gap(
        &self,
        id: u64,
    ) -> composition_compat::Result<Result<(), Failure>> {
        self.caller()?.content_gap(id).await
    }
}
impl Audit {
    fn caller(&self) -> composition_compat::Result<NetworkAuditClient> {
        let caller = composition_compat::active_context().ok_or_else(|| {
            composition_compat::Error::InvalidOperation(
                "审计调用缺少真实 core caller".into(),
            )
        })?;
        Ok(self.audit.in_context(caller))
    }
}

/// 在已装配 network.audit 的原 Application 中安装代理。
pub async fn install(
    application: &crate::Application,
) -> composition_compat::Result<()> {
    application
        .install::<Audit>(AuditInputs {
            application: application.clone(),
        })
        .await?;
    Ok(())
}
