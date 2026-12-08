//! 本地受管模型、工具与临时 Journal 的运行边界回归。
use magumu_run_controller::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
#[path = "../../test-support/language.rs"]
#[allow(dead_code)]
mod language;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

struct ModelFixture(Rc<RefCell<Vec<ModelRequest>>>);
impl Model for ModelFixture {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.0.borrow().is_empty();
        self.0.borrow_mut().push(request);
        Box::pin(async move {
            if first {
                for id in ["one", "two"] {
                    events
                        .send(ModelEvent::Call(ToolCall {
                            id: id.into(),
                            name: "fixture.wait".into(),
                            arguments: json!({}),
                        }))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
            } else {
                events
                    .send(ModelEvent::Text("completed".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
struct WaitTool(Rc<Notify>, Rc<Notify>, Rc<Cell<usize>>);
impl Tool for WaitTool {
    fn execute(
        &self,
        context: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let (entered, release, count) =
            (self.0.clone(), self.1.clone(), self.2.clone());
        Box::pin(async move {
            count.set(count.get() + 1);
            if count.get() == 2 {
                entered.notify_one();
            }
            tokio::select! {
                _ = release.notified() => Ok(json!({"ok": true})),
                _ = context.cancel.cancelled() => Err(Error::Cancelled),
            }
        })
    }
}
async fn idle(client: &Client, agent: Id) -> Snapshot {
    idle_with_deadline(client, agent, Duration::from_secs(10)).await
}
async fn idle_with_deadline(
    client: &Client,
    agent: Id,
    deadline: Duration,
) -> Snapshot {
    tokio::time::timeout(deadline, async {
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if state.agents[&agent].current.is_none()
                && state.agents[&agent].queue.is_empty()
            {
                return state;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}
async fn create(client: &Client, root: &std::path::Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: "control".into(),
            role: "reviewer".into(),
            model: "fixture".into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
async fn submit(client: &Client, agent: Id) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: "original".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}
async fn tools_scenario(stop: bool, force: bool) {
    let root = tempfile::tempdir().unwrap();
    let requests = Rc::new(RefCell::new(vec![]));
    let entered = Rc::new(Notify::new());
    let release = Rc::new(Notify::new());
    let tools = Tools::default();
    let _registration = tools
        .register(
            ToolSpec {
                name: "fixture.wait".into(),
                description: "fixture".into(),
                input: json!({"type":"object"}),
                output: json!({"type":"object"}),
                generation: 0,
                parallel: true,
                permission: Permission::Read,
                default_policy: None,
            },
            WaitTool(entered.clone(), release.clone(), Rc::new(Cell::new(0))),
        )
        .unwrap();
    let mut config = AgentSettings::demo();
    config.roles[1].tools.push("fixture.wait".into());
    let client = start(
        config,
        BTreeMap::from([(
            "fixture".into(),
            Rc::new(ModelFixture(requests.clone())) as Rc<dyn Model>,
        )]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = create(&client, root.path()).await;
    let task = submit(&client, agent).await;
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    for text in ["first-interjection", "second-interjection"] {
        client
            .command(Command::Interject {
                agent,
                text: text.into(),
            })
            .await
            .unwrap();
    }
    assert_eq!(requests.borrow().len(), 1);
    assert!(matches!(
        client.command(Command::ClearSession { agent }).await,
        Err(Error::InvalidTransition(_))
    ));
    if stop {
        client
            .command(Command::StopCurrent {
                agent,
                force: false,
            })
            .await
            .unwrap();
        assert!(
            client.snapshot().await.unwrap().agents[&agent]
                .current
                .is_some()
        );
    }
    if force {
        client
            .command(Command::StopCurrent { agent, force: true })
            .await
            .unwrap();
    } else {
        release.notify_waiters();
    }
    let snapshot = idle(&client, agent).await;
    assert!(snapshot.tasks.is_empty());
    assert_eq!(snapshot.tools.len(), 2);
    let session = &snapshot.sessions[&snapshot.agents[&agent].session];
    assert_eq!(
        session.messages.iter().filter(|m| m.role == "tool").count(),
        2
    );
    if stop {
        assert_eq!(requests.borrow().len(), 3);
        assert_eq!(snapshot.turns[&task].execution.state, TaskState::Cancelled);
        assert!(
            snapshot
                .interjections
                .iter()
                .all(|q| q.delivered && snapshot.turns.contains_key(&q.id))
        );
        let ordinary = session
            .messages
            .iter()
            .filter(|message| message.role == "user")
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            ordinary,
            ["original", "first-interjection", "second-interjection"]
        );
        assert_eq!(snapshot.turns.len(), 3);
    } else {
        assert_eq!(snapshot.turns[&task].execution.state, TaskState::Completed);
        let requests = requests.borrow();
        assert_eq!(requests.len(), 2);
        let messages = &requests[1].messages;
        for text in ["first-interjection", "second-interjection"] {
            assert_eq!(
                messages
                    .iter()
                    .filter(|m| m.role == "user" && m.content.contains(text))
                    .count(),
                1,
                "{messages:?}"
            );
        }
        let first = messages
            .iter()
            .position(|m| m.content.contains("first-interjection"))
            .unwrap();
        assert!(
            messages[..first]
                .iter()
                .filter(|m| m.role == "tool")
                .count()
                == 2
        );
    }
    let old = snapshot.agents[&agent].session;
    let new = client
        .command(Command::ClearSession { agent })
        .await
        .unwrap();
    let cleared = client.snapshot().await.unwrap();
    assert_ne!(old, new);
    assert_eq!(
        cleared.sessions[&old].messages.len(),
        session.messages.len()
    );
    assert!(cleared.sessions[&new].messages.is_empty());
    assert!(cleared.interjections.is_empty());
    client.shutdown().await.unwrap();
}
#[tokio::test]
async fn interjections_follow_complete_parallel_group_once() {
    tokio::task::LocalSet::new()
        .run_until(bounded_tools_scenario(false, false))
        .await;
}
#[tokio::test]
async fn gentle_stop_drains_group_and_transfers_pending_inputs_once() {
    tokio::task::LocalSet::new()
        .run_until(bounded_tools_scenario(true, false))
        .await;
}

#[tokio::test]
async fn escalation_cancels_active_tools_and_still_pairs_every_call() {
    tokio::task::LocalSet::new()
        .run_until(bounded_tools_scenario(true, true))
        .await;
}

async fn bounded_tools_scenario(stop: bool, force: bool) {
    tokio::time::timeout(Duration::from_secs(20), tools_scenario(stop, force))
        .await
        .expect("运行控制场景须在 20 秒内回收");
}

#[tokio::test]
async fn gentle_stop_expires_approval_and_never_dispatches_waiting_tool() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let requests = Rc::new(RefCell::new(vec![]));
            let count = Rc::new(Cell::new(0));
            let tools = Tools::default();
            let _registration = tools
                .register(
                    ToolSpec {
                        name: "fixture.wait".into(),
                        description: "fixture".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        parallel: false,
                        permission: Permission::Write,
                        default_policy: None,
                    },
                    WaitTool(
                        Rc::new(Notify::new()),
                        Rc::new(Notify::new()),
                        count.clone(),
                    ),
                )
                .unwrap();
            let mut config = AgentSettings::demo();
            config.roles[0].tools.push("fixture.wait".into());
            let client = start(
                config,
                BTreeMap::from([(
                    "fixture".into(),
                    Rc::new(ModelFixture(requests.clone())) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "approval".into(),
                    role: "implementer".into(),
                    model: "fixture".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            submit(&client, agent).await;
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state
                        .interactions
                        .values()
                        .any(|i| !i.expired && i.answer.is_none())
                    {
                        break;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            client
                .command(Command::StopCurrent {
                    agent,
                    force: false,
                })
                .await
                .unwrap();
            let state = idle(&client, agent).await;
            assert_eq!(count.get(), 0);
            assert!(state.interactions.values().all(|i| i.expired));
            let session = &state.sessions[&state.agents[&agent].session];
            assert_eq!(
                session.messages.iter().filter(|m| m.role == "tool").count(),
                2
            );
            assert_eq!(requests.borrow().len(), 1);
            client.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn double_stop_keeps_real_synchronous_c_owned_until_drain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let _attachments = tool_provider::temporary(&app).await;
            // SAFETY: 由测试调度器固定的本地语言组件，运行于隔离线程。
            let library = unsafe {
                composition_native::NativeLibrary::open_isolated(
                    language::library_path(),
                    None,
                )
                .await
            }
            .unwrap();
            let scope = app.scope_root("test.stop-c", vec![]).await.unwrap();
            let object = library
                .object_async(&app.executor(), scope.context())
                .await
                .unwrap();
            let object = composition_host::language::retain(
                scope,
                app.executor(),
                object,
            )
            .unwrap();
            let _backend = app
                .provide(
                    composition_compat::language::contract("lua", 2),
                    move |owner, executor| {
                        let object = object.clone();
                        Box::pin(async move {
                            composition_host::language::discovery(
                                &executor, owner, object,
                            )
                        })
                    },
                )
                .await
                .unwrap();
            let host = LuaTools::in_application(app.clone()).unwrap();
            let tools = Tools::in_application(app.clone());
            let _registration = host
                .register(
                    &tools,
                    ToolSpec {
                        name: "fixture.wait".into(),
                        description: "finite C".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        generation: 0,
                        parallel: true,
                        permission: Permission::Read,
                        default_policy: None,
                    },
                    concat!(
                        "return function(args) local s=string.rep('a',50000);",
                        "string.find(s,'a*Z');return {done=true} end",
                    )
                    .into(),
                )
                .await
                .unwrap();
            let mut config = AgentSettings::demo();
            config.roles[1].tools.push("fixture.wait".into());
            let requests = Rc::new(RefCell::new(vec![]));
            let client = start_in_application(
                app.clone(),
                config,
                BTreeMap::from([(
                    "fixture".into(),
                    Rc::new(ModelFixture(requests.clone())) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = create(&client, root.path()).await;
            submit(&client, agent).await;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if app
                        .status()
                        .await
                        .unwrap()
                        .fibers
                        .iter()
                        .any(|f| f.name == "lua-tool-call")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            client
                .command(Command::StopCurrent {
                    agent,
                    force: false,
                })
                .await
                .unwrap();
            client
                .command(Command::StopCurrent { agent, force: true })
                .await
                .unwrap();
            assert!(
                client.snapshot().await.unwrap().agents[&agent]
                    .current
                    .is_some()
            );
            assert!(library.live_instances() > 0);
            assert!(
                app.status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .any(|f| f.name == "lua-tool-call")
            );
            let state =
                idle_with_deadline(&client, agent, Duration::from_secs(120))
                    .await;
            assert_eq!(requests.borrow().len(), 1);
            assert!(state.resources.values().all(|status| status.released));
            assert_eq!(
                state.sessions[&state.agents[&agent].session]
                    .messages
                    .iter()
                    .filter(|message| message.role == "tool")
                    .count(),
                2
            );
            client.shutdown().await.unwrap();
            host.close().await.unwrap();
            app.shutdown().await.unwrap();
            library.drain().await.unwrap();
            assert_eq!(library.live_instances(), 0);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
