//! ACP 连接级调用域：关闭先唤醒快照等待，再取消并排空本连接创建的 Agent。
use super::coordinator::Coordinator;
use crate::coordinator::ActorClient as Client;
use crate::{Command, Id, Result, Snapshot};
use composition_compat::{
    component_interface,
    portable::{CallContext, CallEffect, ServiceRef},
};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use tokio_util::sync::CancellationToken;

struct State {
    coordinator: Coordinator,
    stop: CancellationToken,
    agents: RefCell<BTreeSet<Id>>,
    closing: futures_util::lock::Mutex<()>,
}
/// 可信 ACP provider 的单连接能力，不能把等待遗留到热卸载之后。
pub struct CoordinatorSession(Rc<State>);
#[component_interface(
    namespace = "agent",
    name = "module_coordinator_session",
    version = 2,
    portable
)]
impl CoordinatorSession {
    /// 进入原协调器，记下本连接真正创建的 Agent，关闭时由原 Actor 回收。
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        let _operation = self.0.closing.lock().await;
        if self.0.stop.is_cancelled() {
            return Ok(Err(crate::Error::Cancelled));
        }
        let creates = matches!(
            command,
            Command::CreateAgent { .. } | Command::CreateExternalAgent { .. }
        );
        let result = self.0.coordinator.command(command).await?;
        if creates && let Ok(agent) = &result {
            self.0.agents.borrow_mut().insert(*agent);
        }
        Ok(result)
    }
    /// 等待新快照；close 会同步唤醒全部已接受的长轮询。
    pub async fn snapshot(
        &self,
        after: Option<u64>,
    ) -> composition_compat::Result<Result<Snapshot>> {
        tokio::select! {
            _ = self.0.stop.cancelled() => Ok(Err(crate::Error::Cancelled)),
            result = self.0.coordinator.snapshot(after) => result,
        }
    }
    /// 等待原持久化检查点，连接关闭后明确拒绝新工作。
    pub async fn durable(
        &self,
    ) -> composition_compat::Result<Result<Snapshot>> {
        if self.0.stop.is_cancelled() {
            return Ok(Err(crate::Error::Cancelled));
        }
        self.0.coordinator.durable().await
    }
    /// 取消原 Run，权限、Journal 和真实执行回收仍归宿主。
    pub async fn cancel_current(
        &self,
        agent: Id,
    ) -> composition_compat::Result<Result<()>> {
        self.0.coordinator.cancel_current(agent).await
    }
    /// 观察连接结束或原 Application 关闭。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        tokio::select! {
            _ = self.0.stop.cancelled() => Ok(()),
            result = self.0.coordinator.cancelled() => result,
        }
    }
    /// 连接退出时在等待 broker tasks 之前调用，确保宿主回调完整排空。
    pub async fn close(&self) -> composition_compat::Result<Result<()>> {
        Ok(close(self.0.clone()).await)
    }
}
pub(super) fn open(
    context: CallContext,
    client: Client,
) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>> {
    let state = Rc::new(State {
        coordinator: Coordinator::new(client),
        stop: CancellationToken::new(),
        agents: RefCell::new(BTreeSet::new()),
        closing: futures_util::lock::Mutex::new(()),
    });
    let session =
        context.publish(Rc::new(CoordinatorSession(state.clone())))?;
    let value = ServiceRef::new(session)?;
    Ok(CallEffect::new(
        value,
        Box::new(move |_| {
            Box::pin(async move {
                close(state).await.map_err(|error| {
                    composition_compat::Error::InvalidOperation(
                        error.to_string(),
                    )
                })
            })
        }),
    ))
}
async fn close(state: Rc<State>) -> Result<()> {
    state.stop.cancel();
    let _closing = state.closing.lock().await;
    if let Some(result) = observed_completion(&state) {
        return result;
    }
    let agents = state.agents.borrow().iter().copied().collect::<Vec<_>>();
    if agents.is_empty() {
        return Ok(());
    }
    for agent in &agents {
        if let Err(error) = state
            .coordinator
            .cancel_current(*agent)
            .await
            .map_err(foreign)?
        {
            return observed_completion(&state).unwrap_or(Err(error));
        }
    }
    let mut after = None;
    loop {
        let snapshot =
            match state.coordinator.snapshot(after).await.map_err(foreign)? {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    return observed_completion(&state).unwrap_or(Err(error));
                }
            };
        if agents.iter().all(|id| {
            snapshot
                .agents
                .get(id)
                .is_none_or(|agent| agent.current.is_none())
        }) {
            state.agents.borrow_mut().clear();
            return Ok(());
        }
        after = Some(snapshot.sequence);
    }
}
fn observed_completion(state: &State) -> Option<Result<()>> {
    let result = state.coordinator.shutdown_result()?;
    if result.is_ok() {
        state.agents.borrow_mut().clear();
    }
    Some(result)
}
fn foreign(error: composition_compat::Error) -> crate::Error {
    crate::Error::Protocol(error.to_string())
}
