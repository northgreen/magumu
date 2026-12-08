//! 可信 ACP provider 的协调器能力；保持原 Actor、权限和 Journal 权威。
pub use super::coordinator_session::{
    CoordinatorSession, CoordinatorSessionClient,
};
use crate::coordinator::ActorClient as Client;
use crate::{Command, Id, Result, Snapshot};
use composition_compat::component_interface;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};

/// 仅由可信组合根授予 ACP provider，禁止授予普通模型或工具模块。
#[derive(composition_host::Component)]
pub struct Coordinator {
    #[input]
    client: Client,
}
#[component_interface(
    namespace = "agent",
    name = "module_coordinator",
    version = 2,
    portable
)]
impl Coordinator {
    /// 在组件初始化时取得连接能力，关闭后会唤醒宿主快照等待。
    pub fn open(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>>
    {
        super::coordinator_session::open(context, self.client.clone())
    }
    /// 原样进入原协调器命令通道，返回实际身份或明确业务错误。
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        Ok(self.client.command(command).await)
    }
    /// 查询或等待指定 sequence 之后的真实快照；父关闭时退出等待。
    pub async fn snapshot(
        &self,
        after: Option<u64>,
    ) -> composition_compat::Result<Result<Snapshot>> {
        let mut events = self.client.subscribe();
        let application = self.client.application();
        let cancellation = application.cancellation();
        loop {
            let snapshot = match self.client.snapshot().await {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(Err(error)),
            };
            if after.is_none_or(|sequence| snapshot.sequence > sequence) {
                return Ok(Ok(snapshot));
            }
            tokio::select! {
                _ = cancellation.cancelled() => {
                    return Ok(Err(crate::Error::Cancelled));
                },
                event = events.recv() => {
                    if matches!(event,
                        Err(tokio::sync::broadcast::error::RecvError::Closed))
                    {
                        return Ok(Err(crate::Error::Interrupted));
                    }
                },
            }
        }
    }
    /// 等待原 Journal 的持久化确认，不创建旁路快照。
    pub async fn durable(
        &self,
    ) -> composition_compat::Result<Result<Snapshot>> {
        Ok(self.client.durable_snapshot().await)
    }
    /// 取消原 Agent 的当前 Run；已确认 idle 时视为幂等完成。
    pub async fn cancel_current(
        &self,
        agent: Id,
    ) -> composition_compat::Result<Result<()>> {
        let result =
            self.client.command(Command::CancelCurrent { agent }).await;
        Ok(match result {
            Ok(_) => Ok(()),
            Err(crate::Error::InvalidTransition(_)) => {
                match self.client.snapshot().await {
                    Ok(snapshot)
                        if snapshot
                            .agents
                            .get(&agent)
                            .is_some_and(|agent| agent.current.is_none()) =>
                    {
                        Ok(())
                    }
                    Ok(_) => Err(crate::Error::InvalidTransition(
                        "ACP取消状态冲突".into(),
                    )),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        })
    }
    /// 模块观察父关闭，只有观察权。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.client.application().cancellation().cancelled().await;
        Ok(())
    }
}
impl Coordinator {
    pub(super) fn shutdown_result(&self) -> Option<Result<()>> {
        self.client.shutdown_result()
    }
    pub(super) fn new(client: Client) -> Self {
        Self { client }
    }
}

/// 组合根显式授予原 Client，跨 Application 注入立即拒绝。
pub async fn install(
    application: &crate::Application,
    client: Client,
) -> composition_compat::Result<()> {
    if !application.same_instance(&client.application()) {
        return Err(composition_compat::Error::InvalidOperation(
            "协调器能力属于其他 Application".into(),
        ));
    }
    application
        .install::<Coordinator>(CoordinatorInputs { client })
        .await?;
    Ok(())
}
