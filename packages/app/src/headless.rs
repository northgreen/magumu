//! 一次性 headless 入口经同一 Application 提交命令并等待会话终态。
use composition_compat::{ExportObject, GuestContext, component_interface};
use composition_host::{Application, ComponentAssembly, PreparedAssembly};
use magumu_session_api::control::{
    CoordinatorServiceClient, EventStreamClient,
};
use magumu_session_api::{Command, Error, Id, Result, TaskState};
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(composition_host::Component)]
struct Headless {
    #[inject]
    coordinator: CoordinatorServiceClient,
    #[input]
    agent: Id,
    #[input]
    // The input remains consumed if a dependency causes reactivation.
    prompt: Rc<RefCell<Option<String>>>,
}

#[component_interface(namespace = "app", name = "headless", version = 1)]
impl Headless {
    /// 提交一次消息，保留已确认的调度结果及业务错误类型。
    pub async fn run(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self.run_once(caller).await)
    }
}

impl Headless {
    async fn run_once(&self, caller: GuestContext) -> Result<()> {
        let text = self.prompt.take().ok_or_else(|| {
            Error::InvalidTransition("headless prompt already submitted".into())
        })?;
        let coordinator = self.coordinator.in_context(caller.clone());
        let turn = coordinator
            .command(Command::SendMessage {
                agent: self.agent,
                text,
                blocks: vec![],
            })
            .await
            .map_err(protocol)??;
        let subscription = coordinator.subscribe().await.map_err(protocol)?;
        let events = EventStreamClient::new(subscription.object, caller)
            .map_err(protocol)?;
        let outcome = tokio::time::timeout(
            Duration::from_secs(120),
            wait_for_turn(&coordinator, &events, turn),
        )
        .await
        .map_err(|_| Error::Model("headless timeout".into()))
        .and_then(|result| result);
        // 超时只结束观察，显式关闭流以唤醒 core 已受理的下一次读取。
        outcome.and(events.close().await.map_err(protocol))
    }
}

async fn wait_for_turn(
    coordinator: &CoordinatorServiceClient,
    events: &EventStreamClient,
    turn: Id,
) -> Result<()> {
    loop {
        let mut snapshot = coordinator.snapshot().await.map_err(protocol)??;
        let turn = snapshot.turns.remove(&turn).ok_or(Error::Interrupted)?;
        let execution = &turn.execution;
        match execution.state {
            TaskState::Completed
            | TaskState::Failed
            | TaskState::Cancelled
            | TaskState::Interrupted => {
                println!("{}", serde_json::to_string_pretty(&turn)?);
                return if execution.state == TaskState::Completed {
                    Ok(())
                } else {
                    Err(execution.error.clone().unwrap_or(Error::Interrupted))
                };
            }
            TaskState::AwaitingInput => {
                return Err(Error::PermissionDenied(
                    concat!(
                        "headless mode requires explicit ",
                        "interactive authorization; run TUI"
                    )
                    .into(),
                ));
            }
            _ => {}
        }
        // 游标落后时重新读取快照，与原 broadcast 接收路径行为一致。
        match events.next().await.map_err(protocol)? {
            Ok(_) | Err(Error::Protocol(_)) => {}
            Err(error) => return Err(error),
        }
    }
}

/// 安装一次性入口，在独立调用作用域内观察结果，再退役该组件。
pub(super) async fn run(
    application: &Application,
    agent: Id,
    prompt: String,
) -> Result<()> {
    let prepared = prepare(agent, prompt).map_err(protocol)?;
    let installed = application
        .install_prepared(prepared)
        .await
        .map_err(protocol)?;
    super::startup_timing::record_assembly(application, "headless").await;
    let outcome = call_once(application).await;
    outcome.and(installed.retire().await.map_err(protocol))
}

/// Freeze the entry's dependency and launch input before activation.
fn prepare(
    agent: Id,
    prompt: String,
) -> composition_compat::Result<PreparedAssembly> {
    Headless::prepare(HeadlessInputs {
        agent,
        prompt: Rc::new(RefCell::new(Some(prompt))),
    })
}

async fn call_once(application: &Application) -> Result<()> {
    let interface = Headless::interface_id().key();
    let scope = application
        .scope("headless.run", vec![interface.clone()])
        .await
        .map_err(protocol)?;
    let outcome = async {
        let object = scope.require(&interface).await.map_err(protocol)?;
        let client =
            HeadlessClient::new(object, scope.context()).map_err(protocol)?;
        client.run().await.map_err(protocol)?
    }
    .await;
    outcome.and(scope.close().await.map_err(protocol))
}

fn protocol(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_coordinator_leaves_no_entry_or_endpoints() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let interface = Headless::interface_id().key();
                let endpoints = app.executor().live_endpoints();
                let result = run(&app, 1, "unsubmitted".into()).await;
                assert!(matches!(result, Err(Error::Protocol(_))));
                assert!(app.provider(&interface).await.unwrap().is_none());
                assert_eq!(app.executor().live_endpoints(), endpoints);
                app.shutdown().await.unwrap();
            })
            .await;
    }
}
