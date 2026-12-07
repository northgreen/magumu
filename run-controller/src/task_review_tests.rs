//! 受管审查的身份、持久确认、排空与迟到版本屏障。
use crate::coordinator::ActorClient as Client;
use crate::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;

#[tokio::test]
async fn budget_ancestry_unifies_delegation_split_review_and_rejects_cycles() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let client = start(
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .runtime;
            let mut ids = Vec::new();
            for index in 0..3 {
                ids.push(
                    client
                        .command(Command::CreateTask {
                            title: format!("预算祖先 {index}"),
                            acceptance: "统一记账".into(),
                            parent: ids.last().copied(),
                            dependencies: vec![],
                        })
                        .await
                        .unwrap(),
                );
            }
            let mut snapshot = client.snapshot().await.unwrap();
            client.shutdown().await.unwrap();
            let expected = vec![ids[2], ids[1], ids[0]];
            assert_eq!(snapshot.task_budget_chain(ids[2]).unwrap(), expected);
            assert_eq!(
                snapshot.task_scope_chain(ids[2]).unwrap(),
                vec![ids[2]]
            );
            snapshot
                .task_metadata
                .get_mut(&ids[1])
                .unwrap()
                .split_parent = Some(ids[0]);
            snapshot.task_metadata.get_mut(&ids[2]).unwrap().review_of =
                Some(ReviewBinding {
                    task: ids[1],
                    artifact: 0,
                    executor: 0,
                });
            assert_eq!(snapshot.task_budget_chain(ids[2]).unwrap(), expected);
            snapshot.tasks.get_mut(&ids[0]).unwrap().parent = Some(ids[2]);
            assert!(matches!(
                snapshot.task_budget_chain(ids[2]).map_err(Error::from),
                Err(Error::InvalidTransition(_))
            ));
        })
        .await;
}

struct ReviewBarrier {
    first: Cell<bool>,
    entered: Rc<Notify>,
    release: Rc<Notify>,
}
impl Model for ReviewBarrier {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let review = request.tools.iter().any(|t| t.name == "task_review");
        let wait = review && self.first.replace(false);
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            if wait {
                entered.notify_one();
                release.notified().await;
            }
            let event = if review {
                ModelEvent::Call(ToolCall {
                    id: "verdict".into(),
                    name: "task_review".into(),
                    arguments: serde_json::json!({"accepted": true,
                        "reason": "实际审查"}),
                })
            } else {
                ModelEvent::Call(ToolCall {
                    id: "complete".into(),
                    name: "task_complete".into(),
                    arguments: serde_json::json!({"summary": "成果"}),
                })
            };
            events.send(event).await.map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}
async fn submit(
    client: &Client,
    agent: Id,
    task: Id,
    run: Id,
    lease: u64,
) -> Result<TaskCompletion> {
    let (reply, response) = tokio::sync::oneshot::channel();
    client
        .tx
        .send(crate::coordinator::Input::TaskExit {
            agent,
            task,
            run,
            lease,
            action: TaskExit::Review(ReviewVerdict {
                accepted: true,
                reason: "绑定实际成果".into(),
            }),
            reply,
        })
        .await
        .unwrap();
    response.await.unwrap()
}
async fn wait(client: &Client, task: Id) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.tasks[&task].state == TaskState::Completed {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn review_identity_and_artifact_are_bound_until_real_drain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for rework in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let entered = Rc::new(Notify::new());
                let release = Rc::new(Notify::new());
                let model: Rc<dyn Model> = Rc::new(ReviewBarrier {
                    first: Cell::new(true),
                    entered: entered.clone(),
                    release: release.clone(),
                });
                let mut config = AgentSettings::demo();
                config.context_limit = 1_000_000;
                let client = start(
                    config,
                    BTreeMap::from([("test".into(), model)]),
                    Tools::default(),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap()
                .runtime;
                let owner = client
                    .command(Command::CreateAgent {
                        name: "执行者".into(),
                        role: "implementer".into(),
                        model: "test".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                client
                    .command(Command::SetYolo {
                        scope: ApprovalScope::Workspace,
                        enabled: true,
                    })
                    .await
                    .unwrap();
                let task = client
                    .command(Command::StartTask {
                        agent: owner,
                        title: "原任务".into(),
                        acceptance: "审查排空与版本".into(),
                        budget: TaskBudget::default(),
                        blocks: vec![],
                    })
                    .await
                    .unwrap();
                entered.notified().await;
                let snapshot = client.snapshot().await.unwrap();
                let artifact = snapshot.tasks[&task].lease;
                let review =
                    snapshot.task_metadata(task).unwrap().review_task.unwrap();
                let execution = &snapshot.tasks[&review];
                let agent = execution.assigned.unwrap();
                let run = *execution.attempts.last().unwrap();
                assert_ne!(agent, owner);
                assert!(matches!(
                    submit(&client, owner, review, run, execution.lease).await,
                    Err(Error::TaskCompletionRejected(
                        TaskCompletionRejection::Stale
                    ))
                ));
                if rework {
                    client
                        .command(Command::Rework {
                            task,
                            revision: snapshot.tasks[&task].revision,
                            instruction: "人工修订".into(),
                        })
                        .await
                        .unwrap();
                    assert!(
                        submit(&client, agent, review, run, execution.lease)
                            .await
                            .is_err()
                    );
                } else {
                    submit(&client, agent, review, run, execution.lease)
                        .await
                        .unwrap();
                    let pending = client.durable_snapshot().await.unwrap();
                    assert_eq!(
                        pending.tasks[&task].state,
                        TaskState::AwaitingReview
                    );
                    assert!(
                        pending.task_metadata(task).unwrap().reviews.is_empty()
                    );
                }
                release.notify_one();
                let snapshot = wait(&client, task).await;
                let reviews = &snapshot.task_metadata(task).unwrap().reviews;
                let automatic: Vec<_> =
                    reviews.iter().filter(|review| review.automatic).collect();
                assert_eq!(automatic.len(), 1);
                assert_eq!(automatic[0].artifact, snapshot.tasks[&task].lease);
                if rework {
                    assert_ne!(automatic[0].artifact, artifact);
                }
                client.shutdown().await.unwrap();
            }
        })
        .await;
}
