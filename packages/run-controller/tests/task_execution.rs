//! 显式任务的付费边界、完成协议与人工验收分别可观察。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6))]
    #[test]
    fn unlimited_steps_pass_old_ceiling_and_preserve_task_budget(
        natural in 33usize..37,
    ) {
        local(async move {
            let script = (0..natural).map(|index| Ok(vec![
                ModelEvent::Text(format!("进度 {index}")),
                ModelEvent::Finished,
            ])).chain(std::iter::once(Ok(vec![
                ModelEvent::Call(complete("done")),
                ModelEvent::Finished,
            ]))).collect::<VecDeque<_>>();
            for limit in [None, Some(2)] {
                let mut config = AgentSettings::demo();
                config.max_steps = None;
                let (client, _root, agent) =
                    fixture_config(config, script.clone()).await;
                let task = client.command(Command::StartTask {
                    agent,
                    title: "无限轮次".into(),
                    acceptance: "验证预算和完成".into(),
                    budget: TaskBudget {
                        max_model_requests: limit,
                        ..Default::default()
                    },
                    blocks: vec![],
                }).await.unwrap();
                let snapshot = wait(&client, task).await;
                let task = &snapshot.tasks[&task];
                assert_eq!(task.budget.max_model_requests, limit);
                if let Some(limit) = limit {
                    assert_eq!(task.state, TaskState::Failed);
                    assert_eq!(task.usage.model_requests, limit);
                    assert_eq!(task.error, Some(Error::TaskBudgetExceeded(
                        TaskBudgetDimension::ModelRequests,
                    )));
                } else {
                    assert_eq!(task.state, TaskState::AwaitingReview);
                    assert_eq!(task.usage.model_requests, (natural + 1) as u64);
                    assert!(task.completion.is_some());
                }
                client.shutdown().await.unwrap();
            }
        });
    }

    #[test]
    fn task_continues_until_bound_completion(natural in 1usize..4) {
        local(async move {
            let mut script = VecDeque::new();
            for index in 0..natural {
                script.push_back(Ok(vec![ModelEvent::Text(format!("进度 {index}")),
                    ModelEvent::Finished]));
            }
            script.push_back(Ok(vec![ModelEvent::Call(complete("done")),
                ModelEvent::Finished]));
            let (client, _root, agent) = fixture(script).await;
            let task = client.command(Command::StartTask {
                agent, title: "显式任务".into(), acceptance: "人工验收".into(),
                budget: TaskBudget { max_model_requests: Some((natural + 1) as u64),
                    ..Default::default() }, blocks: vec![],
            }).await.unwrap();
            let snapshot = wait(&client, task).await;
            let task = &snapshot.tasks[&task];
            assert_eq!(task.state, TaskState::AwaitingReview);
            assert_eq!(task.usage.model_requests, (natural + 1) as u64);
            assert_eq!(task.usage.tool_calls, 1);
            let completion = task.completion.as_ref().unwrap();
            assert_eq!(completion.agent, agent);
            assert_eq!(completion.lease, task.lease);
            let run = &snapshot.runs[&completion.run];
            assert_eq!(run.subject, ExecutionSubject::Task(task.id));
            assert_eq!(run.requests.len(), natural + 1);
            assert_eq!(snapshot.tools.iter().filter(|tool| {
                tool.run == run.id && tool.name == "task_complete"
                    && tool.error.is_none()
            }).count(), 1);
            let session = snapshot.agents[&agent].session;
            assert_eq!(snapshot.sessions[&session].messages.iter()
                .filter(|message| message.run == Some(run.id)
                    && message.role == "user").count(), natural + 1);
            let durable = client.durable_snapshot().await.unwrap();
            assert!(durable.tasks[&task.id].completion.is_some());
            client.command(Command::Accept { task: task.id,
                revision: task.revision }).await.unwrap();
            assert_eq!(client.snapshot().await.unwrap().tasks[&task.id].state,
                TaskState::Completed);
            client.shutdown().await.unwrap();
        });
    }

    #[test]
    fn natural_language_completion_stops_at_persistent_budget(limit in 1u64..5) {
        local(async move {
            let script = (0..limit).map(|_| Ok(vec![
                ModelEvent::Text("任务已经完成".into()), ModelEvent::Finished,
            ])).collect();
            let (client, _root, agent) = fixture(script).await;
            let task = client.command(Command::StartTask {
                agent, title: "必须经协议完成".into(), acceptance: "检查完成工具".into(),
                budget: TaskBudget { max_model_requests: Some(limit),
                    ..Default::default() }, blocks: vec![],
            }).await.unwrap();
            let snapshot = wait(&client, task).await;
            assert_eq!(snapshot.tasks[&task].state, TaskState::Failed);
            assert_eq!(snapshot.tasks[&task].error, Some(Error::TaskBudgetExceeded(
                TaskBudgetDimension::ModelRequests)));
            assert_eq!(snapshot.tasks[&task].usage.model_requests, limit);
            assert!(snapshot.tasks[&task].completion.is_none());
            client.shutdown().await.unwrap();
        });
    }
}

fn complete(id: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "task_complete".into(),
        arguments: serde_json::json!({"summary": "执行完成，等待人工验收"}),
    }
}
fn local(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(future));
}
async fn fixture(
    script: VecDeque<Result<Vec<ModelEvent>>>,
) -> (Client, tempfile::TempDir, Id) {
    fixture_config(AgentSettings::demo(), script).await
}

async fn fixture_config(
    config: AgentSettings,
    script: VecDeque<Result<Vec<ModelEvent>>>,
) -> (Client, tempfile::TempDir, Id) {
    let model: Rc<dyn Model> = Rc::new(ScriptedModel(RefCell::new(script)));
    fixture_model(config, model).await
}

async fn fixture_model(
    mut config: AgentSettings,
    model: Rc<dyn Model>,
) -> (Client, tempfile::TempDir, Id) {
    let root = tempfile::tempdir().unwrap();
    let tools = Tools::default();
    config.context_limit = 1_000_000;
    // 回归只使用内存模型和少量临时文件，资源保底按该规模隔离。
    config.resources.filesystem_floor_bytes =
        std::num::NonZeroU64::new(1 << 20).unwrap();
    let client = start(
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "task-owner".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    (client, root, agent)
}

/// 观察真实模型取消并确认future完成清理。
struct CancellableModel {
    entered: Rc<tokio::sync::Notify>,
    drained: Rc<std::cell::Cell<bool>>,
}

impl Model for CancellableModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let entered = self.entered.clone();
        let drained = self.drained.clone();
        Box::pin(async move {
            events
                .send(ModelEvent::Text("等待取消".into()))
                .await
                .map_err(|_| Error::Interrupted)?;
            entered.notify_one();
            cancel.cancelled().await;
            drained.set(true);
            Err(Error::Cancelled)
        })
    }
}

#[tokio::test]
async fn unlimited_steps_still_cancel_and_drain_real_model() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut config = AgentSettings::demo();
            config.max_steps = None;
            let entered = Rc::new(tokio::sync::Notify::new());
            let drained = Rc::new(std::cell::Cell::new(false));
            let (client, _root, agent) = fixture_model(
                config,
                Rc::new(CancellableModel {
                    entered: entered.clone(),
                    drained: drained.clone(),
                }),
            )
            .await;
            let task = client
                .command(Command::StartTask {
                    agent,
                    title: "取消无限执行".into(),
                    acceptance: "等待真实回收".into(),
                    budget: TaskBudget::default(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                entered.notified(),
            )
            .await
            .unwrap();
            let revision =
                client.snapshot().await.unwrap().tasks[&task].revision;
            client
                .command(Command::Cancel {
                    task,
                    revision,
                    cascade: true,
                })
                .await
                .unwrap();
            let snapshot = wait(&client, task).await;
            assert_eq!(snapshot.tasks[&task].state, TaskState::Cancelled);
            assert!(drained.get());
            client.shutdown().await.unwrap();
        })
        .await;
}
async fn wait(client: &Client, task: Id) -> Snapshot {
    let mut events = client.subscribe();
    let result =
        // 跨越默认32轮上限的案例还包含每轮检查点和完整上下文投影。
        tokio::time::timeout(std::time::Duration::from_secs(180), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                if snapshot.tasks[&task].state.terminal()
                    || (snapshot.tasks[&task].state
                        == TaskState::AwaitingReview
                        && snapshot
                            .agents
                            .values()
                            .all(|agent| agent.current != Some(task)))
                {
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
            let task = &snapshot.tasks[&task];
            panic!(
                "{error}: state={:?}, usage={:?}, error={:?}, active={:?}",
                task.state,
                task.usage,
                task.error,
                snapshot
                    .agents
                    .values()
                    .map(|agent| agent.current)
                    .collect::<Vec<_>>()
            );
        }
    }
}
