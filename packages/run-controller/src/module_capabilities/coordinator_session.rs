//! ACP 连接级调用域：关闭先拒绝新查询，再取消并排空本连接创建的 Agent。
use super::coordinator::{CoordinatorSession, RuntimeCoordinator};
use crate::coordinator::ActorClient as Client;
use crate::{Command, Error, Id, Result};
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use futures_util::future::LocalBoxFuture;
use magumu_session_api::module_capabilities::coordinator::PromptTurn;
use magumu_session_api::module_capabilities::coordinator_session::CoordinatorSessionBackend;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use tokio_util::sync::CancellationToken;

struct State {
    coordinator: RuntimeCoordinator,
    stop: CancellationToken,
    agents: RefCell<BTreeSet<Id>>,
    closing: futures_util::lock::Mutex<()>,
}
impl State {
    fn authorize_agent(&self, agent: Id) -> Result<()> {
        if self.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.agents.borrow().contains(&agent) {
            return Err(Error::PermissionDenied("ACP connection agent".into()));
        }
        Ok(())
    }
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
    fn prompt_turn(
        &self,
        agent: Id,
        turn: Id,
        after: Option<u64>,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<Option<PromptTurn>>>,
    > {
        Box::pin(async move {
            if let Err(error) = self.authorize_agent(agent) {
                return Ok(Err(error));
            }
            Ok(self.coordinator.prompt_turn(agent, turn, after).await)
        })
    }
    fn agent_busy(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<bool>>> {
        Box::pin(async move {
            if let Err(error) = self.authorize_agent(agent) {
                return Ok(Err(error));
            }
            Ok(self.coordinator.agent_busy(agent).await)
        })
    }
    /// 等待原持久化检查点，连接关闭后明确拒绝新工作。
    fn durable(
        &self,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move {
            if self.stop.is_cancelled() {
                return Ok(Err(crate::Error::Cancelled));
            }
            Ok(self.coordinator.durable().await)
        })
    }
    /// 取消原 Run，权限、Journal 和真实执行回收仍归宿主。
    fn cancel_current(
        &self,
        agent: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move {
            if let Err(error) = self.authorize_agent(agent) {
                return Ok(Err(error));
            }
            self.coordinator.cancel_current(agent).await
        })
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
    for agent in agents {
        if let Err(error) = state.coordinator.wait_idle(agent).await {
            return observed_completion(state).unwrap_or(Err(error));
        }
    }
    state.agents.borrow_mut().clear();
    Ok(())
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
