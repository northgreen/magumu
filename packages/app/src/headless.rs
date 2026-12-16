//! 一次性 headless 入口经同一 Application 提交命令并等待会话终态。
use composition_compat::{ExportObject, GuestContext, component_interface};
use composition_host::{Application, ComponentAssembly, PreparedAssembly};
use magumu_run_controller::components::coordinator::turn_query::{
    self, TurnQueryClient,
};
use magumu_session_api::control::{
    CoordinatorServiceClient, EventStreamClient,
};
use magumu_session_api::{Command, Error, Id, Result, TaskState};
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(composition_host::Component)]
struct Headless {
    #[inject]
    coordinator: CoordinatorServiceClient,
    #[inject]
    turns: TurnQueryClient,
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
        let turns = self.turns.in_context(caller.clone());
        let events = EventStreamClient::new(subscription.object, caller)
            .map_err(protocol)?;
        let outcome = tokio::time::timeout(
            Duration::from_secs(120),
            wait_for_turn(&turns, &events, turn),
        )
        .await
        .map_err(|_| Error::Model("headless timeout".into()))
        .and_then(|result| result);
        // 超时只结束观察，显式关闭流以唤醒 core 已受理的下一次读取。
        outcome.and(events.close().await.map_err(protocol))
    }
}

async fn wait_for_turn(
    turns: &TurnQueryClient,
    events: &EventStreamClient,
    turn: Id,
) -> Result<()> {
    loop {
        let turn = turns.read(turn).await.map_err(protocol)??;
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
        // 游标落后时重新读取当前轮次，再继续消费同一游标。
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
    super::product_entry::run(
        application,
        "headless",
        application.install_prepared(prepared),
        call_once(application),
        async |entry| entry.retire().await,
    )
    .await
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
        .scope(
            "headless.run",
            vec![interface.clone(), turn_query::INTERFACE.into()],
        )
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
    use composition_compat::{ComponentValue, Effect, Object, Value};
    use magumu_run_controller::{
        AgentSettings, Client, DemoModel, Journal, Model, Snapshot, Tools,
        components::journal, start_in_application,
    };
    use std::{collections::BTreeMap, path::Path};
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn headless_reads_turns_from_the_original_actor() {
        tokio::task::LocalSet::new()
            .run_until(check_turn_queries())
            .await;
    }

    async fn check_turn_queries() {
        let directory = tempfile::tempdir().unwrap();
        let app = Application::new();
        app.start().await.unwrap();
        let (client, agent) =
            start_agent(&app, directory.path(), Journal::memory()).await;

        check_duplicate_entry(&app, agent).await;
        assert!(client.snapshot().await.unwrap().turns.is_empty());

        tokio::time::timeout(
            Duration::from_secs(5),
            run(&app, agent, "headless prompt".into()),
        )
        .await
        .unwrap()
        .unwrap();
        let snapshot = client.snapshot().await.unwrap();
        assert_eq!(snapshot.turns.len(), 1);
        let (&id, turn) = snapshot.turns.first_key_value().unwrap();
        assert_eq!(turn.execution.state, TaskState::Completed);
        check_query_authorization(&app, id).await;
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }

    async fn start_agent(
        app: &Application,
        workspace: &Path,
        journal: Journal,
    ) -> (Client, Id) {
        let settings = AgentSettings::demo();
        let role = settings.roles[0].name.clone();
        let client = start_in_application(
            app.clone(),
            settings,
            BTreeMap::from([(
                "demo".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(app.clone()),
            journal,
            Snapshot::default(),
        )
        .unwrap()
        .client;
        let agent = client
            .command(Command::CreateAgent {
                name: "headless-test".into(),
                role,
                model: "demo".into(),
                workspace: workspace.into(),
            })
            .await
            .unwrap();
        (client, agent)
    }

    async fn check_duplicate_entry(app: &Application, agent: Id) {
        let interface = Headless::interface_id().key();
        let original = app
            .install_prepared(prepare(agent, "first prompt".into()).unwrap())
            .await
            .unwrap();
        let endpoints = app.executor().live_endpoints();

        let duplicate = run(app, agent, "duplicate prompt".into()).await;
        assert!(matches!(duplicate, Err(Error::Protocol(_))));
        assert_eq!(
            app.provider(&interface).await.unwrap().unwrap().fiber,
            original.component,
        );
        assert_eq!(app.executor().live_endpoints(), endpoints);
        original.retire().await.unwrap();
        assert!(app.provider(&interface).await.unwrap().is_none());
    }

    async fn check_query_authorization(app: &Application, turn: Id) {
        let allowed = app
            .scope("turn-allowed", vec![turn_query::INTERFACE.into()])
            .await
            .unwrap();
        let object = allowed.require(turn_query::INTERFACE).await.unwrap();
        let query = TurnQueryClient::new(object, allowed.context()).unwrap();
        let found = query.read(turn).await.unwrap().unwrap();
        assert_eq!(found.execution.id, turn);
        assert_eq!(found.execution.state, TaskState::Completed);
        assert!(matches!(
            query.read(Id::MAX).await.unwrap(),
            Err(Error::Interrupted),
        ));

        let denied = app.scope("turn-denied", vec![]).await.unwrap();
        assert!(query.in_context(denied.context()).read(turn).await.is_err());
        denied.close().await.unwrap();
        allowed.close().await.unwrap();
    }

    const CANCELLED_PROMPT: &str = "cancel before headless confirmation";

    #[derive(Clone, Default)]
    struct CheckpointGate {
        written: Rc<Notify>,
        release: CancellationToken,
    }

    impl CheckpointGate {
        async fn install(&self, app: &Application) {
            let (host, gate) = (app.clone(), self.clone());
            app.provide(journal::contract(), move |owner, executor| {
                let (app, gate) = (host.clone(), gate.clone());
                Box::pin(async move {
                    Object::export(
                        &executor,
                        owner,
                        journal::contract(),
                        move |_, _, args| {
                            let (app, gate) = (app.clone(), gate.clone());
                            Box::pin(
                                async move { gate.append(&app, args).await },
                            )
                        },
                    )
                })
            })
            .await
            .unwrap();
        }

        async fn append(
            &self,
            app: &Application,
            args: Vec<Value>,
        ) -> composition_compat::Result<Effect> {
            let snapshot = Snapshot::from_value(args[0].clone())?;
            let is_submission = !snapshot.turns.is_empty();
            let storage = "agent.journal_storage/v3";
            let scope = app
                .scope_root("headless-test-checkpoint", vec![storage.into()])
                .await?;
            let write = async {
                let object = scope.require(storage).await?;
                object.invoke(&scope.context(), "append", args).await
            }
            .await;
            let cleanup = scope.close().await;
            let receipt = write?;
            cleanup?;
            if is_submission {
                Result::<()>::from_value(receipt.clone())?
                    .expect("the accepted prompt must reach storage");
                self.written.notify_one();
                self.release.cancelled().await;
            }
            Ok(Effect::read(receipt))
        }
    }

    #[tokio::test]
    async fn cancellation_before_confirmation_drains_headless_without_replay() {
        tokio::task::LocalSet::new()
            .run_until(tokio::time::timeout(
                Duration::from_secs(10),
                check_cancelled_confirmation(),
            ))
            .await
            .expect("headless cancellation and shutdown must drain");
    }

    async fn check_cancelled_confirmation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("headless.jsonl");
        let (journal, snapshot) = Journal::open(&path).unwrap();
        assert!(snapshot.turns.is_empty());
        let app = Application::new();
        app.start().await.unwrap();
        let gate = CheckpointGate::default();
        gate.install(&app).await;
        let (_client, agent) =
            start_agent(&app, directory.path(), journal).await;

        let host = app.clone();
        let headless = tokio::task::spawn_local(async move {
            run(&host, agent, CANCELLED_PROMPT.into()).await
        });
        gate.written.notified().await;
        assert!(!headless.is_finished(), "checkpoint receipt is still gated");
        let accepted = only_submitted_turn(&path);
        let interface = Headless::interface_id().key();
        let entry = app.provider(&interface).await.unwrap().unwrap().fiber;
        let status = app.status().await.unwrap();
        let scope = status
            .fibers
            .iter()
            .find(|fiber| fiber.name == "headless.run")
            .expect("the accepted call must own a headless scope")
            .id;

        app.request_shutdown();
        assert_eq!(headless.await.unwrap(), Err(Error::Cancelled));
        assert!(app.provider(&interface).await.unwrap().is_none());
        let drained = app.status().await.unwrap();
        assert!(drained.get(entry).is_none(), "headless entry still live");
        assert!(drained.get(scope).is_none(), "headless scope still live");

        gate.release.cancel();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
        assert_eq!(only_submitted_turn(&path), accepted);
    }

    fn only_submitted_turn(path: &Path) -> Id {
        let snapshot = Journal::read_latest(path).unwrap();
        assert_eq!(snapshot.turns.len(), 1);
        let (&id, turn) = snapshot.turns.first_key_value().unwrap();
        assert_eq!(turn.execution.title, CANCELLED_PROMPT);
        id
    }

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
