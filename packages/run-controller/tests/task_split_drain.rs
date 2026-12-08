//! 真实事故窗口：父 Run 收到拆分取消后，旧工具仍在排空。
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;

struct DrainingModel {
    first: Cell<bool>,
    entered: Rc<Notify>,
    release: Rc<Notify>,
    children: Rc<Cell<usize>>,
}
impl Model for DrainingModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.first.replace(false);
        let entered = self.entered.clone();
        let release = self.release.clone();
        let children = self.children.clone();
        Box::pin(async move {
            if first {
                entered.notify_one();
                cancel.cancelled().await;
                release.notified().await;
                return Err(Error::Cancelled);
            }
            children.set(children.get() + 1);
            events
                .send(ModelEvent::Call(ToolCall {
                    id: format!("child-{}", children.get()),
                    name: "task_complete".into(),
                    arguments: serde_json::json!({"summary": "子任务完成"}),
                }))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

#[tokio::test]
async fn child_admission_waits_for_original_parent_scope_to_drain() {
    split_drain(false).await;
}

#[tokio::test]
async fn pause_during_split_drain_keeps_parent_resumable() {
    split_drain(true).await;
}

async fn split_drain(pause: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let other = tempfile::tempdir().unwrap();
            let entered = Rc::new(Notify::new());
            let release = Rc::new(Notify::new());
            let children = Rc::new(Cell::new(0));
            let model: Rc<dyn Model> = Rc::new(DrainingModel {
                first: Cell::new(true),
                entered: entered.clone(),
                release: release.clone(),
                children: children.clone(),
            });
            let client = start(
                AgentSettings::demo(),
                BTreeMap::from([("test".into(), model)]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let mut owners = Vec::new();
            for workspace in [root.path(), other.path()] {
                owners.push(
                    client
                        .command(Command::CreateAgent {
                            name: format!("owner-{}", owners.len()),
                            role: "implementer".into(),
                            model: "test".into(),
                            workspace: workspace.into(),
                        })
                        .await
                        .unwrap(),
                );
            }
            let parent = client
                .command(Command::StartTask {
                    agent: owners[0],
                    title: "原任务".into(),
                    acceptance: "排空后拆分".into(),
                    budget: TaskBudget::default(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            entered.notified().await;
            let before = client.snapshot().await.unwrap();
            let run = *before.tasks[&parent].attempts.last().unwrap();
            client
                .command(Command::SplitTask {
                    task: parent,
                    revision: before.tasks[&parent].revision,
                    nodes: vec![TaskSplitNode {
                        title: "子任务".into(),
                        acceptance: "子验收".into(),
                        coverage: "覆盖原任务".into(),
                        dependencies: vec![],
                        agent: Some(owners[1]),
                    }],
                })
                .await
                .unwrap();
            let blocked = client.durable_snapshot().await.unwrap();
            let child =
                blocked.task_metadata(parent).unwrap().split_children[0];
            assert_eq!(children.get(), 0);
            assert!(blocked.tasks[&child].attempts.is_empty());
            assert!(!blocked.task_ready(child));
            assert!(!matches!(
                blocked.runs[&run].state,
                RunState::Completed | RunState::Cancelled | RunState::Failed
            ));
            let mut events = client.subscribe();
            if pause {
                client
                    .command(Command::Pause {
                        task: parent,
                        revision: blocked.tasks[&parent].revision,
                    })
                    .await
                    .unwrap();
            }
            release.notify_one();
            if pause {
                let paused =
                    tokio::time::timeout(Duration::from_secs(10), async {
                        loop {
                            let snapshot = client.snapshot().await.unwrap();
                            if snapshot.runs[&run].state == RunState::Cancelled
                            {
                                break snapshot;
                            }
                            events.recv().await.unwrap();
                        }
                    })
                    .await
                    .unwrap();
                assert_eq!(paused.tasks[&parent].state, TaskState::Paused);
                assert!(paused.task_metadata(parent).unwrap().paused);
                assert_eq!(children.get(), 0);
                assert!(paused.tasks[&child].attempts.is_empty());
                client
                    .command(Command::Resume {
                        task: parent,
                        revision: paused.tasks[&parent].revision,
                    })
                    .await
                    .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if snapshot.tasks[&child].state == TaskState::AwaitingReview
                    {
                        assert_eq!(children.get(), 1);
                        assert_eq!(
                            snapshot.runs[&run].state,
                            RunState::Cancelled
                        );
                        break;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}
