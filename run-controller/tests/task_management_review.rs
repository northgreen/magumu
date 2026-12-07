//! 审查发现回归：委派共享根预算，暂停后重分配保留恢复入口。
use magumu_run_controller::*;
use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::Duration,
};

struct CreatingModel(Rc<Cell<usize>>);
impl Model for CreatingModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let request = self.0.get();
        self.0.set(request + 1);
        Box::pin(async move {
            events
                .send(ModelEvent::Call(ToolCall {
                    id: format!("delegate-{request}"),
                    name: "task.manage".into(),
                    arguments: serde_json::json!({
                        "action": "create", "title": "委派预算子任务",
                        "acceptance": "保留根累计预算",
                    }),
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
fn config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    config.roles[0].tools = vec!["task.manage".into()];
    config
}
async fn owner(client: &Client, root: &std::path::Path, name: &str) -> Id {
    client
        .command(Command::CreateAgent {
            name: name.into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
async fn wait(client: &Client, task: Id, state: TaskState) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.tasks[&task].state == state {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn model_created_delegate_cannot_bypass_exhausted_root_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let requests = Rc::new(Cell::new(0));
            let model: Rc<dyn Model> = Rc::new(CreatingModel(requests.clone()));
            let client = start(
                config(),
                BTreeMap::from([("test".into(), model)]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = owner(&client, root.path(), "预算执行者").await;
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let task = client
                .command(Command::StartTask {
                    agent,
                    title: "根预算".into(),
                    acceptance: "所有委派共同记账".into(),
                    budget: TaskBudget {
                        max_model_requests: Some(1),
                        ..Default::default()
                    },
                    blocks: vec![],
                })
                .await
                .unwrap();
            let snapshot = wait(&client, task, TaskState::Failed).await;
            let child = snapshot
                .tasks
                .values()
                .find(|candidate| candidate.parent == Some(task))
                .unwrap()
                .id;
            assert_eq!(requests.get(), 1);
            client
                .command(Command::AssignTask {
                    task: child,
                    agent,
                    revision: snapshot.tasks[&child].revision,
                })
                .await
                .unwrap();
            let snapshot = client.snapshot().await.unwrap();
            client
                .command(Command::StartAssignedTask {
                    task: child,
                    revision: snapshot.tasks[&child].revision,
                })
                .await
                .unwrap();
            let snapshot = wait(&client, child, TaskState::Failed).await;
            assert_eq!(
                snapshot.tasks[&child].error,
                Some(Error::TaskBudgetExceeded(
                    TaskBudgetDimension::ModelRequests
                ))
            );
            assert_eq!(snapshot.tasks[&task].usage.model_requests, 1);
            assert_eq!(snapshot.tasks[&child].usage.model_requests, 0);
            assert_eq!(snapshot.tasks[&task].usage.tool_calls, 1);
            assert_eq!(snapshot.tasks[&child].usage.tool_calls, 0);
            assert_eq!(requests.get(), 1);
            assert_eq!(snapshot.tasks[&child].parent, Some(task));
            assert_eq!(snapshot.tasks[&child].attempts.len(), 1);
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reassigning_paused_task_preserves_explicit_resume_path() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let model: Rc<dyn Model> =
            Rc::new(ScriptedModel(std::cell::RefCell::new(
            VecDeque::from([Ok(vec![ModelEvent::Call(ToolCall {
                id: "resumed-completion".into(), name: "task_complete".into(),
                arguments: serde_json::json!({"summary": "新执行者完成"}),
            }), ModelEvent::Finished])]),
        )));
        let client = start(config(), BTreeMap::from([("test".into(), model)]),
            Tools::default(), Journal::memory(), Snapshot::default()).unwrap().client;
        let before = owner(&client, root.path(), "旧执行者").await;
        let after = owner(&client, other.path(), "新执行者").await;
        let task = client.command(Command::CreateTask {
            title: "暂停再分配".into(), acceptance: "显式恢复后才执行".into(),
            parent: None, dependencies: vec![],
        }).await.unwrap();
        client.command(Command::AssignTask { task, agent: before, revision: 0 })
            .await.unwrap();
        let snapshot = client.snapshot().await.unwrap();
        client.command(Command::Pause { task,
            revision: snapshot.tasks[&task].revision,
        }).await.unwrap();
        let snapshot = client.snapshot().await.unwrap();
        client.command(Command::AssignTask { task, agent: after,
            revision: snapshot.tasks[&task].revision,
        }).await.unwrap();
        let paused = client.durable_snapshot().await.unwrap();
        assert_eq!(paused.tasks[&task].state, TaskState::Paused);
        assert_eq!(paused.tasks[&task].assigned, Some(after));
        assert!(paused.task_metadata(task).unwrap().paused);
        assert!(paused.tasks[&task].attempts.is_empty());
        assert!(matches!(client.command(Command::StartAssignedTask { task,
            revision: paused.tasks[&task].revision,
        }).await, Err(Error::InvalidTransition(_))));
        client.command(Command::Resume { task,
            revision: paused.tasks[&task].revision,
        }).await.unwrap();
        let snapshot = wait(&client, task, TaskState::AwaitingReview).await;
        assert_eq!(snapshot.tasks[&task].attempts.len(), 1);
        assert_eq!(
            snapshot.tasks[&task].completion.as_ref().unwrap().agent,
            after,
        );
        assert!(!snapshot.task_metadata(task).unwrap().paused);
        assert!(snapshot.agents[&before].current.is_none());
        client.shutdown().await.unwrap();
    }).await;
}
