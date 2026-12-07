use magumu_run_controller::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct WaitModel(Rc<Notify>);
impl Model for WaitModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let started = self.0.clone();
        Box::pin(async move {
            events
                .send(ModelEvent::Text("started".into()))
                .await
                .unwrap();
            started.notify_one();
            cancel.cancelled().await;
            Err(Error::Cancelled)
        })
    }
}
fn setup() -> (Client, Rc<Notify>) {
    let started = Rc::new(Notify::new());
    let models = BTreeMap::from([
        (
            "wait".into(),
            Rc::new(WaitModel(started.clone())) as Rc<dyn Model>,
        ),
        (
            "complete".into(),
            Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "complete-first-task".into(),
                        name: "task_complete".into(),
                        arguments: serde_json::json!({
                            "summary": "执行完成，等待人工验收"
                        }),
                    }),
                    ModelEvent::Finished,
                ]),
                Ok(vec![
                    ModelEvent::Call(ToolCall {
                        id: "complete-second-task".into(),
                        name: "task_complete".into(),
                        arguments: serde_json::json!({
                            "summary": "执行完成，等待人工验收"
                        }),
                    }),
                    ModelEvent::Finished,
                ]),
            ])))) as Rc<dyn Model>,
        ),
    ]);
    (
        start(
            AgentSettings::demo(),
            models,
            Tools::default(),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap()
        .client,
        started,
    )
}
async fn add(
    client: &Client,
    name: &str,
    role: &str,
    model: &str,
    path: &std::path::Path,
) -> Id {
    client
        .command(Command::CreateAgent {
            name: name.into(),
            role: role.into(),
            model: model.into(),
            workspace: path.into(),
        })
        .await
        .unwrap()
}
async fn task(
    client: &Client,
    title: &str,
    parent: Option<Id>,
    dependencies: Vec<Id>,
) -> Id {
    client
        .command(Command::CreateTask {
            title: title.into(),
            acceptance: "inspect result".into(),
            parent,
            dependencies,
        })
        .await
        .unwrap()
}
async fn wait(client: &Client, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = client.subscribe();
        loop {
            let s = client.snapshot().await.unwrap();
            if check(&s) {
                return s;
            }
            let _ = events.recv().await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn pause_resume_handoff_and_late_interactions_preserve_one_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (client, started) = setup();
            let a = add(&client, "A", "reviewer", "wait", dir.path()).await;
            let b = add(&client, "B", "reviewer", "complete", dir.path()).await;
            let t = task(&client, "investigate", None, vec![]).await;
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
            let s =
                wait(&client, |s| s.tasks[&t].state == TaskState::Paused).await;
            assert!(s.agents[&a].current.is_none());
            client
                .command(Command::Resume {
                    task: t,
                    revision: s.tasks[&t].revision,
                })
                .await
                .unwrap();
            started.notified().await;
            let s = client.snapshot().await.unwrap();
            client
                .command(Command::Handoff {
                    task: t,
                    agent: b,
                    revision: s.tasks[&t].revision,
                })
                .await
                .unwrap();
            let s = wait(&client, |s| {
                s.tasks[&t].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(s.tasks[&t].assigned, Some(b));
            assert_eq!(s.tasks[&t].attempts.len(), 3);
            assert!(s.agents[&a].current.is_none());
            assert!(s.tasks[&t].lease >= 3);
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn independent_agents_run_concurrently_and_conflicting_workspaces_queue()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = tempfile::tempdir().unwrap();
            let second = tempfile::tempdir().unwrap();
            let (client, started) = setup();
            let a =
                add(&client, "A", "implementer", "wait", first.path()).await;
            let b =
                add(&client, "B", "implementer", "wait", first.path()).await;
            let c =
                add(&client, "C", "implementer", "wait", second.path()).await;
            let ta = task(&client, "a", None, vec![]).await;
            client
                .command(Command::Assign {
                    task: ta,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            started.notified().await;
            let tb = task(&client, "b", None, vec![]).await;
            client
                .command(Command::Assign {
                    task: tb,
                    agent: b,
                    revision: 0,
                })
                .await
                .unwrap();
            let tc = task(&client, "c", None, vec![]).await;
            client
                .command(Command::Assign {
                    task: tc,
                    agent: c,
                    revision: 0,
                })
                .await
                .unwrap();
            started.notified().await;
            let s = client.snapshot().await.unwrap();
            assert_eq!(s.tasks[&ta].state, TaskState::Running);
            assert_eq!(s.tasks[&tb].state, TaskState::Queued);
            assert_eq!(s.tasks[&tc].state, TaskState::Running);
            client
                .command(Command::Cancel {
                    task: ta,
                    revision: s.tasks[&ta].revision,
                    cascade: true,
                })
                .await
                .unwrap();
            let s = wait(&client, |s| s.tasks[&tb].state == TaskState::Running)
                .await;
            assert_eq!(s.tasks[&ta].state, TaskState::Cancelled);
            client.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn dependency_review_gate_mailbox_and_delegation_authority() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (client, _) = setup();
            let a = add(&client, "reader", "reviewer", "complete", dir.path())
                .await;
            let b =
                add(&client, "writer", "implementer", "complete", dir.path())
                    .await;
            let parent = task(&client, "review", None, vec![]).await;
            client
                .command(Command::Assign {
                    task: parent,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            let child =
                task(&client, "child", Some(parent), vec![parent]).await;
            assert!(matches!(
                client
                    .command(Command::Assign {
                        task: child,
                        agent: b,
                        revision: 0
                    })
                    .await,
                Err(Error::PermissionDenied(_))
            ));
            client
                .command(Command::Assign {
                    task: child,
                    agent: a,
                    revision: 0,
                })
                .await
                .unwrap();
            let s = wait(&client, |s| {
                s.tasks[&parent].state == TaskState::AwaitingReview
            })
            .await;
            assert_eq!(s.tasks[&child].state, TaskState::Blocked);
            client
                .command(Command::Accept {
                    task: parent,
                    revision: s.tasks[&parent].revision,
                })
                .await
                .unwrap();
            wait(&client, |s| {
                s.tasks[&child].state == TaskState::AwaitingReview
            })
            .await;
            let message = client
                .command(Command::Send {
                    from: a,
                    to: b,
                    task: Some(child),
                    reply_to: None,
                    text: "review done".into(),
                })
                .await
                .unwrap();
            client
                .command(Command::Send {
                    from: b,
                    to: a,
                    task: Some(child),
                    reply_to: Some(message),
                    text: "received".into(),
                })
                .await
                .unwrap();
            assert_eq!(client.snapshot().await.unwrap().mail.len(), 2);
            client.shutdown().await.unwrap();
        })
        .await;
}
