use magumu_run_controller::*;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct GateModel {
    started: Rc<tokio::sync::Notify>,
    release: Rc<tokio::sync::Notify>,
    phase: Cell<u8>,
}
impl Model for GateModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let (started, release, phase) =
            (self.started.clone(), self.release.clone(), self.phase.get());
        self.phase.set(phase + 1);
        Box::pin(async move {
            if phase == 0 {
                started.notify_one();
                release.notified().await;
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "c".into(),
                        name: "test.dynamic".into(),
                        arguments: json!({}),
                    }))
                    .await
                    .unwrap();
            } else {
                events.send(ModelEvent::Text("done".into())).await.unwrap();
            }
            events.send(ModelEvent::Finished).await.unwrap();
            Ok(())
        })
    }
}
struct Counter(Rc<Cell<usize>>);
impl Tool for Counter {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let n = self.0.clone();
        Box::pin(async move {
            n.set(n.get() + 1);
            Ok(json!({}))
        })
    }
}
#[tokio::test]
async fn explicit_cancel_overrides_pending_pause_and_handoff() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (started, release) = (
                Rc::new(tokio::sync::Notify::new()),
                Rc::new(tokio::sync::Notify::new()),
            );
            let model = GateModel {
                started: started.clone(),
                release: release.clone(),
                phase: Cell::new(0),
            };
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model) as Rc<dyn Model>,
                )]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let root = tempfile::tempdir().unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "a".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let b = client
                .command(Command::CreateAgent {
                    name: "b".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let t = client
                .command(Command::CreateTask {
                    title: "pending".into(),
                    acceptance: "".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task: t,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            started.notified().await;
            let s = client.snapshot().await.unwrap();
            client
                .command(Command::Pause {
                    task: t,
                    revision: s.tasks[&t].revision,
                })
                .await
                .unwrap();
            let s = client.snapshot().await.unwrap();
            client
                .command(Command::Handoff {
                    task: t,
                    agent: b,
                    revision: s.tasks[&t].revision,
                })
                .await
                .unwrap();
            let s = client.snapshot().await.unwrap();
            client
                .command(Command::Cancel {
                    task: t,
                    revision: s.tasks[&t].revision,
                    cascade: true,
                })
                .await
                .unwrap();
            release.notify_one();
            let mut events = client.subscribe();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let s = client.snapshot().await.unwrap();
                    if s.tasks[&t].state == TaskState::Cancelled {
                        assert_eq!(s.tasks[&t].assigned, Some(a));
                        assert_eq!(s.tasks[&t].attempts.len(), 1);
                        assert!(s.agents[&b].current.is_none());
                        assert!(!s.task_metadata(t).unwrap().paused);
                        break;
                    }
                    let _ = events.recv().await;
                }
            })
            .await
            .unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}
fn spec() -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "test.dynamic".into(),
        description: "test".into(),
        input: json!({"type":"object"}),
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
    }
}
#[tokio::test]
async fn old_tool_snapshot_never_retargets_a_same_named_replacement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let tools = Tools::default();
            let count = Rc::new(Cell::new(0));
            let old = tools.register(spec(), Counter(count.clone())).unwrap();
            let (started, release) = (
                Rc::new(tokio::sync::Notify::new()),
                Rc::new(tokio::sync::Notify::new()),
            );
            let model = GateModel {
                started: started.clone(),
                release: release.clone(),
                phase: Cell::new(0),
            };
            let mut config = AgentSettings::demo();
            config.roles[1].tools.push("test.dynamic".into());
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model) as Rc<dyn Model>,
                )]),
                tools.clone(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let dir = tempfile::tempdir().unwrap();
            let a = client
                .command(Command::CreateAgent {
                    name: "a".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: dir.path().into(),
                })
                .await
                .unwrap();
            let t = client
                .command(Command::SendMessage {
                    agent: a,
                    text: "test".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            started.notified().await;
            drop(old);
            let _new = tools.register(spec(), Counter(count.clone())).unwrap();
            release.notify_one();
            let mut events = client.subscribe();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let s = client.snapshot().await.unwrap();
                    if s.turns[&t].execution.state == TaskState::Completed {
                        assert!(matches!(
                            s.tools[0].error,
                            Some(Error::ToolUnavailable(_))
                        ));
                        assert_ne!(
                            s.runs.values().next().unwrap().requests[0]
                                .tools
                                .iter()
                                .find(|t| t.name == "test.dynamic")
                                .unwrap()
                                .generation,
                            tools.snapshot()[0].generation
                        );
                        break;
                    }
                    let _ = events.recv().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(count.get(), 0);
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn lagged_event_consumers_can_recover_a_complete_snapshot() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(ScriptedModel(RefCell::new(VecDeque::new())))
                        as Rc<dyn Model>,
                )]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let mut events = client.subscribe();
            for i in 0..300 {
                client
                    .command(Command::CreateTask {
                        title: format!("task {i}"),
                        acceptance: "".into(),
                        parent: None,
                        dependencies: vec![],
                    })
                    .await
                    .unwrap();
            }
            assert!(matches!(
                events.recv().await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
            ));
            let s = client.snapshot().await.unwrap();
            assert_eq!(s.tasks.len(), 300);
            assert!(s.sequence >= 300);
            client.shutdown().await.unwrap();
        })
        .await;
}
#[test]
fn journals_exclude_concurrent_owners() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal");
    let (first, _) = Journal::open(&path).unwrap();
    assert!(matches!(Journal::open(&path), Err(Error::Io(_))));
    drop(first);
    assert!(Journal::open(&path).is_ok());
}
