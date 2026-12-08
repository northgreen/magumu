//! 审查回归：受控生成屏障固定排队、父撤权与完成收尾的竞态窗口。
use crate::coordinator::ActorClient as Client;
use crate::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct BarrierModel {
    entered: Rc<Notify>,
    release: Rc<Notify>,
    first: Cell<bool>,
    write: bool,
}
impl Model for BarrierModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.first.replace(false);
        let (entered, release, write) =
            (self.entered.clone(), self.release.clone(), self.write);
        Box::pin(async move {
            if first {
                entered.notify_one();
                tokio::select! {
                    _ = release.notified() => {},
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                }
            }
            let event = if first && write {
                ModelEvent::Call(ToolCall {
                    id: "review-write".into(),
                    name: "fs.patch".into(),
                    arguments: serde_json::json!({
                        "path": "file",
                        "expected": "before",
                        "replacement": "after",
                    }),
                })
            } else {
                ModelEvent::Text("done".into())
            };
            events.send(event).await.map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
fn barrier(write: bool) -> (Rc<dyn Model>, Rc<Notify>, Rc<Notify>) {
    let entered = Rc::new(Notify::new());
    let release = Rc::new(Notify::new());
    (
        Rc::new(BarrierModel {
            entered: entered.clone(),
            release: release.clone(),
            first: Cell::new(true),
            write,
        }),
        entered,
        release,
    )
}
async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}
async fn agent(client: &Client, root: &std::path::Path, model: &str) -> Id {
    client
        .command(Command::CreateAgent {
            name: "review".into(),
            role: "implementer".into(),
            model: model.into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn completed_message_keeps_the_next_turn_independent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (model, entered, release) = barrier(false);
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), model)]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .runtime;
            let owner = agent(&client, root.path(), "test").await;
            let first = client
                .command(Command::SendMessage {
                    agent: owner,
                    text: "first".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            entered.notified().await;
            release.notify_one();
            wait(&client, |s| {
                s.turns[&first].execution.state == TaskState::Completed
            })
            .await;
            let second = client
                .command(Command::SendMessage {
                    agent: owner,
                    text: "second".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot = wait(&client, |s| {
                s.turns[&second].execution.state == TaskState::Completed
            })
            .await;
            assert_eq!(snapshot.tasks.len(), 0);
            assert!(snapshot.interjections.is_empty());
            assert_ne!(
                snapshot.turns[&first].execution.attempts,
                snapshot.turns[&second].execution.attempts
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn review_completion_keeps_accept_and_rework_behind_drain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (model, entered, release) = barrier(false);
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), model)]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .runtime;
            let owner = agent(&client, root.path(), "test").await;
            let task = client
                .command(Command::StartTask {
                    agent: owner,
                    title: "review barrier".into(),
                    acceptance: "drain first".into(),
                    budget: TaskBudget::default(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            entered.notified().await;
            let snapshot = client.snapshot().await.unwrap();
            let execution = &snapshot.tasks[&task];
            let run = *execution.attempts.last().unwrap();
            let (reply, response) = tokio::sync::oneshot::channel();
            // 等价于 Worker 私有对象提交后阻塞在 core close，生成屏障保持旧 Run 活跃。
            client
                .tx
                .send(crate::coordinator::Input::CompleteTask {
                    agent: owner,
                    task,
                    run,
                    lease: execution.lease,
                    summary: "ready".into(),
                    reply,
                })
                .await
                .unwrap();
            response.await.unwrap().unwrap();
            let snapshot = client.durable_snapshot().await.unwrap();
            let execution = &snapshot.tasks[&task];
            assert!(execution.completion.is_some());
            assert_eq!(execution.state, TaskState::Running);
            assert!(matches!(
                client
                    .command(Command::Pause {
                        task,
                        revision: execution.revision,
                    })
                    .await,
                Err(Error::TaskCompletionRejected(
                    TaskCompletionRejection::AlreadyCompleted
                ))
            ));
            assert!(matches!(
                client
                    .command(Command::Accept {
                        task,
                        revision: execution.revision,
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            assert!(matches!(
                client
                    .command(Command::Rework {
                        task,
                        revision: execution.revision,
                        instruction: "again".into(),
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            // 完成事实已确认时，取消命令保留 AlreadyCompleted 合同；释放旧执行。
            assert!(matches!(
                client
                    .command(Command::CancelCurrent { agent: owner })
                    .await,
                Err(Error::TaskCompletionRejected(
                    TaskCompletionRejection::AlreadyCompleted
                ))
            ));
            release.notify_one();
            wait(&client, |s| s.agents[&owner].current.is_none()).await;
            assert_eq!(
                client.snapshot().await.unwrap().tasks[&task].state,
                TaskState::AwaitingReview
            );
            assert_eq!(
                client.snapshot().await.unwrap().tasks[&task].lease,
                execution.lease
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn review_live_parent_write_revoke_reaches_internal_child() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("file"), "before").unwrap();
            let (child, entered, release) = barrier(true);
            let parent: Rc<dyn Model> =
                Rc::new(ScriptedModel(std::cell::RefCell::new(
                    std::collections::VecDeque::from([Ok(vec![
                        ModelEvent::Call(ToolCall {
                            id: "spawn".into(),
                            name: "subagent".into(),
                            arguments: serde_json::json!({
                                "role": "child", "model": "child",
                                "tools": ["fs.patch"], "prompt": "write file",
                            }),
                        }),
                        ModelEvent::Finished,
                    ])]),
                )));
            let mut config = AgentSettings::demo();
            let mut child_role = config.roles[0].clone();
            child_role.name = "child".into();
            child_role.confirm_write = false;
            config.roles.push(child_role);
            let tools = Tools::default();
            let _registrations = tools.builtins().unwrap();
            let client = start(
                config,
                BTreeMap::from([
                    ("parent".into(), parent),
                    ("child".into(), child),
                ]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .runtime;
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let owner = agent(&client, root.path(), "parent").await;
            let turn = client
                .command(Command::SendMessage {
                    agent: owner,
                    text: "parent".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            if tokio::time::timeout(Duration::from_secs(10), entered.notified())
                .await
                .is_err()
            {
                let snapshot = client.snapshot().await.unwrap();
                panic!(
                    "未到达子模型屏障：turns={:?} runs={:?} tools={:?}",
                    snapshot
                        .turns
                        .iter()
                        .map(|(id, turn)| {
                            (id, &turn.execution.state, &turn.execution.error)
                        })
                        .collect::<Vec<_>>(),
                    snapshot
                        .runs
                        .values()
                        .map(|run| { (run.id, &run.state, &run.error) })
                        .collect::<Vec<_>>(),
                    snapshot
                        .tools
                        .iter()
                        .map(|tool| { (&tool.name, &tool.state, &tool.error) })
                        .collect::<Vec<_>>(),
                );
            }
            let mut role =
                client.snapshot().await.unwrap().roles["implementer"].clone();
            role.write = false;
            client.command(Command::UpdateRole(role)).await.unwrap();
            release.notify_one();
            let snapshot =
                wait(&client, |s| s.turns[&turn].execution.state.terminal())
                    .await;
            assert_eq!(
                std::fs::read_to_string(root.path().join("file")).unwrap(),
                "before"
            );
            assert!(snapshot.tools.iter().any(|tool| {
                tool.name == "fs.patch"
                    && matches!(
                        &tool.error,
                        Some(Error::PermissionRejected(
                            permission::PermissionDenied {
                                kind: permission::DenialKind::HardBoundary,
                                ..
                            }
                        ))
                    )
            }));
            assert!(snapshot.tasks.is_empty());
            client.shutdown().await.unwrap();
        })
        .await;
}
