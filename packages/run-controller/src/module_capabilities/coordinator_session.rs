//! ACP 连接级调用域：关闭先唤醒快照等待，再取消并排空本连接创建的 Agent。
use super::coordinator::{CoordinatorSession, RuntimeCoordinator};
use crate::coordinator::ActorClient as Client;
use crate::{Command, Id, Result, Snapshot};
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use futures_util::future::LocalBoxFuture;
use magumu_session_api::module_capabilities::coordinator_session::CoordinatorSessionBackend;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use tokio_util::sync::CancellationToken;

struct State {
    coordinator: RuntimeCoordinator,
    stop: CancellationToken,
    agents: RefCell<BTreeSet<Id>>,
    closing: futures_util::lock::Mutex<()>,
}
impl CoordinatorSessionBackend for State {
    /// 进入原协调器，记下本连接真正创建的 Agent，关闭时由原 Actor 回收。
    fn command(
        &self,
        command: Command,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Id>>> {
        Box::pin(async move {
            let _operation = self.closing.lock().await;
            if self.stop.is_cancelled() {
                return Ok(Err(crate::Error::Cancelled));
            }
            let creates = matches!(
                command,
                Command::CreateAgent { .. }
                    | Command::CreateExternalAgent { .. }
            );
            let result = self.coordinator.command(command).await?;
            if creates && let Ok(agent) = &result {
                self.agents.borrow_mut().insert(*agent);
            }
            Ok(result)
        })
    }
    /// 等待新快照；close 会同步唤醒全部已接受的长轮询。
    fn snapshot(
        &self,
        after: Option<u64>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>> {
        Box::pin(async move {
            tokio::select! {
                _ = self.stop.cancelled() => Ok(Err(crate::Error::Cancelled)),
                result = self.coordinator.snapshot(after) => result,
            }
        })
    }
    /// 等待原持久化检查点，连接关闭后明确拒绝新工作。
    fn durable(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>> {
        Box::pin(async move {
            if self.stop.is_cancelled() {
                return Ok(Err(crate::Error::Cancelled));
            }
            self.coordinator.durable().await
        })
    }
    /// 取消原 Run，权限、Journal 和真实执行回收仍归宿主。
    fn cancel_current(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(self.coordinator.cancel_current(agent))
    }
    /// 观察连接结束或原 Application 关闭。
    fn cancelled(&self) -> LocalBoxFuture<'_, composition_compat::Result<()>> {
        Box::pin(async move {
            tokio::select! {
                _ = self.stop.cancelled() => Ok(()),
                result = self.coordinator.cancelled() => result,
            }
        })
    }
    /// 连接退出时在等待 broker tasks 之前调用，确保宿主回调完整排空。
    fn close(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move { Ok(close(self).await) })
    }
}
pub(super) fn open(
    context: CallContext,
    client: Client,
) -> composition_compat::Result<CallEffect<ServiceRef<CoordinatorSession>>> {
    let state = Rc::new(State {
        coordinator: RuntimeCoordinator::new(client),
        stop: CancellationToken::new(),
        agents: RefCell::new(BTreeSet::new()),
        closing: futures_util::lock::Mutex::new(()),
    });
    let session =
        context.publish(Rc::new(CoordinatorSession::new(state.clone())))?;
    let value = ServiceRef::new(session)?;
    Ok(CallEffect::new(
        value,
        Box::new(move |_| {
            Box::pin(async move {
                close(&state).await.map_err(|error| {
                    composition_compat::Error::InvalidOperation(
                        error.to_string(),
                    )
                })
            })
        }),
    ))
}
async fn close(state: &State) -> Result<()> {
    state.stop.cancel();
    let _closing = state.closing.lock().await;
    if let Some(result) = observed_completion(state) {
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
            return observed_completion(state).unwrap_or(Err(error));
        }
    }
    let mut after = None;
    loop {
        let snapshot =
            match state.coordinator.snapshot(after).await.map_err(foreign)? {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    return observed_completion(state).unwrap_or(Err(error));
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
