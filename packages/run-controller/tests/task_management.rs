//! 使用真实 Worker、临时 Journal 和生成属性验证任务管理入口。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};

struct ReviewModel {
    reviews: Cell<usize>,
    reject: bool,
    stop: bool,
}
impl Model for ReviewModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let review = request.tools.iter().any(|t| t.name == "task_review");
        let (name, arguments) = if review {
            let count = self.reviews.get();
            self.reviews.set(count + 1);
            (
                "task_review",
                serde_json::json!({
                    "accepted": !self.reject || count > 0,
                    "reason": format!("独立审查 {count}")
                }),
            )
        } else if self.stop {
            (
                "task_stop",
                serde_json::json!({"blocked": true,
                "reason": "等待输入", "evidence": "保留已写成果"}),
            )
        } else {
            (
                "task_complete",
                serde_json::json!({"summary": "可验收成果"}),
            )
        };
        let id = format!("exit-{}", self.reviews.get());
        Box::pin(async move {
            events
                .send(ModelEvent::Call(ToolCall {
                    id,
                    name: name.into(),
                    arguments,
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
fn local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(30), future)
                .await
                .unwrap();
        }));
}
async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let mut events = client.subscribe();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    match result {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let snapshot = client.snapshot().await.unwrap();
            let runs = snapshot
                .runs
                .values()
                .map(|run| {
                    serde_json::json!({
                        "id": run.id, "task": run.task, "agent": run.agent,
                        "state": run.state, "steps": run.steps,
                        "requests": run.requests.len(), "error": run.error,
                    })
                })
                .collect::<Vec<_>>();
            panic!(
                "任务等待超时：{error}\n{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "tasks": snapshot.tasks,
                    "task_metadata": snapshot.task_metadata,
                    "runs": runs,
                }))
                .unwrap()
            );
        }
    }
}
async fn fixture(
    root: &std::path::Path,
    reject: bool,
    stop: bool,
    yolo: bool,
) -> (Client, Id) {
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    // 此组只通过可信 Client 管理任务；模型仅使用宿主注入的退出工具。
    // 收窄目录使落盘检查点聚焦任务事实，避免复制无关工具 Schema。
    for role in &mut config.roles {
        role.tools.clear();
    }
    let model: Rc<dyn Model> = Rc::new(ReviewModel {
        reviews: Cell::new(0),
        reject,
        stop,
    });
    let (journal, snapshot) = Journal::open(&root.join("journal")).unwrap();
    let client = start(
        config,
        BTreeMap::from([("test".into(), model)]),
        Tools::default(),
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "执行者".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await
        .unwrap();
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Workspace,
            enabled: yolo,
        })
        .await
        .unwrap();
    (client, agent)
}
async fn create(client: &Client, title: &str, dependencies: Vec<Id>) -> Id {
    client
        .command(Command::CreateTask {
            title: title.into(),
            acceptance: "检查真实成果".into(),
            parent: None,
            dependencies,
        })
        .await
        .unwrap()
}
async fn revision(client: &Client, task: Id) -> u64 {
    client.snapshot().await.unwrap().tasks[&task].revision
}

#[test]
fn split_children_advance_revision_only_on_assignment() {
    local(async {
        let root = tempfile::tempdir().unwrap();
        let (client, agent) = fixture(root.path(), false, false, false).await;
        let task = create(&client, "整体", vec![]).await;
        let initial_revision = revision(&client, task).await;
        let nodes = [(None, vec![]), (Some(agent), vec![0])]
            .into_iter()
            .enumerate()
            .map(|(index, (agent, dependencies))| TaskSplitNode {
                title: format!("子任务 {index}"),
                acceptance: "子验收".into(),
                coverage: format!("覆盖 {index}"),
                dependencies,
                agent,
            })
            .collect();
        client
            .command(Command::SplitTask {
                task,
                revision: initial_revision,
                nodes,
            })
            .await
            .unwrap();
        let snapshot = client.durable_snapshot().await.unwrap();
        let children = &snapshot.task_metadata(task).unwrap().split_children;
        let [unassigned, assigned] = children.as_slice() else {
            panic!("拆分应产生两个子任务");
        };
        assert_eq!(snapshot.tasks[unassigned].assigned, None);
        assert_eq!(snapshot.tasks[unassigned].revision, initial_revision);
        assert_eq!(snapshot.tasks[assigned].assigned, Some(agent));
        assert_eq!(snapshot.tasks[assigned].revision, initial_revision + 1);
        client.shutdown().await.unwrap();
    });
}
async fn accept(client: &Client, task: Id) {
    let snapshot = wait(client, |s| {
        s.tasks[&task].state == TaskState::AwaitingReview
    })
    .await;
    client
        .command(Command::Accept {
            task,
            revision: snapshot.tasks[&task].revision,
        })
        .await
        .unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]
    #[test]
    fn manual_create_allocate_start_remains_separate(title in "[a-z]{1,20}") {
        local(async move {
            let root = tempfile::tempdir().unwrap();
            let (client, agent) =
                fixture(root.path(), false, false, false).await;
            let task = create(&client, &title, vec![]).await;
            client.command(Command::AssignTask { task, agent,
                revision: revision(&client, task).await }).await.unwrap();
            let snapshot = client.durable_snapshot().await.unwrap();
            assert!(snapshot.tasks[&task].attempts.is_empty());
            assert!(!snapshot.task_metadata(task).unwrap().started);
            client.command(Command::StartAssignedTask { task,
                revision: snapshot.tasks[&task].revision }).await.unwrap();
            accept(&client, task).await;
            assert_eq!(client.snapshot().await.unwrap().tasks[&task]
                .attempts.len(), 1);
            client.shutdown().await.unwrap();
            let (_, restored) = Journal::open(&root.path().join("journal"))
                .unwrap();
            assert_eq!(restored.tasks[&task].state, TaskState::Completed);
            assert_eq!(restored.task_metadata(task).unwrap().reviews.len(), 1);
        });
    }

    #[test]
    fn automatic_review_rework_uses_root_budget(title in "[a-z]{1,20}") {
        local(async move {
            let root = tempfile::tempdir().unwrap();
            let (client, agent) = fixture(root.path(), true, false, true).await;
            let task = client.command(Command::StartTask {
                agent, title, acceptance: "整体审查".into(),
                budget: TaskBudget { max_model_requests: Some(4),
                    ..Default::default() }, blocks: vec![],
            }).await.unwrap();
            let snapshot = wait(&client, |s| {
                s.tasks[&task].state == TaskState::Completed
            }).await;
            let t = &snapshot.tasks[&task];
            assert_eq!(t.usage.model_requests, 4);
            assert_eq!(t.usage.tool_calls, 4);
            assert_eq!(t.attempts.len(), 2);
            let metadata = snapshot.task_metadata(task).unwrap();
            assert_eq!(metadata.reviews.len(), 2);
            assert!(!metadata.reviews[0].verdict.accepted);
            assert!(metadata.reviews[1].verdict.accepted);
            for review in &metadata.reviews {
                assert!(review.automatic);
                assert_ne!(review.reviewer, Some(agent));
                assert_eq!(snapshot.runs[&review.run.unwrap()].state,
                    RunState::Completed);
            }
            assert_ne!(metadata.reviews[0].artifact,
                metadata.reviews[1].artifact);
            client.shutdown().await.unwrap();
        });
    }

    #[test]
    fn explicit_stop_is_quiet_and_restorable(title in "[a-z]{1,20}") {
        local(async move {
            let root = tempfile::tempdir().unwrap();
            let (client, agent) =
                fixture(root.path(), false, true, false).await;
            let task = client.command(Command::StartTask {
                agent, title, acceptance: "停止事实".into(),
                budget: TaskBudget::default(), blocks: vec![],
            }).await.unwrap();
            let snapshot = wait(&client, |s| {
                s.tasks[&task].state == TaskState::Blocked
                    && s.agents[&agent].current.is_none()
            }).await;
            assert_eq!(snapshot.tasks[&task].usage.model_requests, 1);
            assert!(snapshot.tasks[&task].completion.is_none());
            let stop = snapshot.task_metadata(task).unwrap().stop.as_ref()
                .unwrap();
            assert!(stop.blocked);
            assert!(stop.run.is_some());
            client.shutdown().await.unwrap();
            let (_, restored) = Journal::open(&root.path().join("journal"))
                .unwrap();
            assert_eq!(restored.task_metadata(task).unwrap().stop.as_ref()
                .unwrap().evidence, "保留已写成果");
        });
    }

    #[test]
    fn split_pause_multisink_and_shadow_are_atomic(width in 2usize..5) {
        local(async move {
            let root = tempfile::tempdir().unwrap();
            let (client, agent) =
                fixture(root.path(), false, false, false).await;
            let prerequisite = create(&client, "前置", vec![]).await;
            let task = create(&client, "整体", vec![prerequisite]).await;
            client.command(Command::AssignTask { task, agent,
                revision: revision(&client, task).await }).await.unwrap();
            client.command(Command::StartAssignedTask { task,
                revision: revision(&client, task).await }).await.unwrap();
            let nodes = (0..width).map(|index| TaskSplitNode {
                title: format!("并行 {index}"), acceptance: "子验收".into(),
                coverage: format!("覆盖 {index}"), dependencies: vec![],
                agent: None,
            }).collect::<Vec<_>>();
            let before = client.snapshot().await.unwrap();
            let mut invalid = nodes.clone();
            invalid[0].dependencies = vec![1];
            invalid[1].dependencies = vec![0];
            assert!(client.command(Command::SplitTask { task,
                revision: revision(&client, task).await, nodes: invalid })
                .await.is_err());
            let rejected = client.durable_snapshot().await.unwrap();
            assert_eq!(rejected.tasks.len(), before.tasks.len());
            assert_eq!(rejected.next_id, before.next_id);
            assert_eq!(rejected.tasks[&task].revision, before.tasks[&task].revision);
            assert_eq!(rejected.agents[&agent].queue, before.agents[&agent].queue);
            client.command(Command::SplitTask { task,
                revision: revision(&client, task).await, nodes })
                .await.unwrap();
            let snapshot = client.durable_snapshot().await.unwrap();
            let metadata = snapshot.task_metadata(task).unwrap();
            assert_eq!(metadata.shadow.as_ref().unwrap().title, "整体");
            let children = metadata.split_children.clone();
            assert_eq!(children.len(), width);
            for id in &children {
                assert!(snapshot.tasks[id].attempts.is_empty());
                assert!(!snapshot.task_ready(*id));
            }
            client.command(Command::Pause { task,
                revision: revision(&client, task).await }).await.unwrap();
            let paused = client.snapshot().await.unwrap();
            for id in &children {
                assert_eq!(paused.tasks[id].state, snapshot.tasks[id].state);
            }
            client.command(Command::Assign { task: prerequisite, agent,
                revision: revision(&client, prerequisite).await })
                .await.unwrap();
            accept(&client, prerequisite).await;
            let paused = client.snapshot().await.unwrap();
            assert!(children.iter().all(|id| !paused.task_ready(*id)));
            client.command(Command::Resume { task,
                revision: revision(&client, task).await }).await.unwrap();
            for id in &children { accept(&client, *id).await; }
            accept(&client, task).await;
            let snapshot = client.durable_snapshot().await.unwrap();
            assert!(snapshot.task_metadata(task).unwrap().integrating);
            assert_eq!(snapshot.tasks[&task].usage.model_requests,
                width as u64 + 1);
            assert_eq!(snapshot.tasks[&task].attempts.len(), 1);
            client.shutdown().await.unwrap();
            let (_, restored) = Journal::open(&root.path().join("journal"))
                .unwrap();
            assert_eq!(restored.task_metadata(task).unwrap().split_children,
                children);
        });
    }

    #[test]
    fn successors_wait_for_review_in_both_modes(title in "[a-z]{1,20}") {
        local(async move {
            for automatic in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (client, agent) = fixture(root.path(), false, false,
                    automatic).await;
                let task = create(&client, &title, vec![]).await;
                let next = create(&client, "后继", vec![task]).await;
                client.command(Command::Assign { task: next, agent,
                    revision: revision(&client, next).await }).await.unwrap();
                let before = client.snapshot().await.unwrap();
                assert!(before.tasks[&next].attempts.is_empty());
                client.command(Command::Assign { task, agent,
                    revision: revision(&client, task).await }).await.unwrap();
                if !automatic {
                    let snapshot = wait(&client, |s| {
                        s.tasks[&task].state == TaskState::AwaitingReview
                    }).await;
                    assert!(snapshot.tasks[&next].attempts.is_empty());
                    accept(&client, task).await;
                }
                let snapshot = wait(&client, |s| {
                    s.tasks[&next].state == if automatic {
                        TaskState::Completed
                    } else { TaskState::AwaitingReview }
                }).await;
                assert_eq!(snapshot.tasks[&next].attempts.len(), 1);
                assert_eq!(snapshot.tasks[&task].state, TaskState::Completed);
                client.shutdown().await.unwrap();
            }
        });
    }

    #[test]
    fn reviewer_budget_failure_is_explicit_and_never_accepts(
        title in "[a-z]{1,20}",
    ) {
        local(async move {
            let root = tempfile::tempdir().unwrap();
            let (client, agent) =
                fixture(root.path(), false, false, true).await;
            let task = client.command(Command::StartTask {
                agent, title, acceptance: "审查预算".into(),
                budget: TaskBudget { max_model_requests: Some(1),
                    ..Default::default() }, blocks: vec![],
            }).await.unwrap();
            let snapshot = wait(&client, |s| {
                s.task_metadata(task).unwrap().review_blocked.is_some()
            }).await;
            assert_eq!(snapshot.tasks[&task].state, TaskState::AwaitingReview);
            assert_eq!(snapshot.tasks[&task].usage.model_requests, 1);
            assert!(snapshot.task_metadata(task).unwrap().reviews.is_empty());
            let review = snapshot.task_metadata(task).unwrap().review_task
                .unwrap();
            assert_eq!(snapshot.tasks[&review].error,
                Some(Error::TaskBudgetExceeded(
                    TaskBudgetDimension::ModelRequests)));
            assert_eq!(snapshot.tasks[&review].usage.model_requests, 0);
            client.shutdown().await.unwrap();
        });
    }
}
