//! 显式任务的付费边界、完成协议与人工验收分别可观察。
use magumu_agent::*;
use proptest::prelude::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6))]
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
async fn fixture(script: VecDeque<Result<Vec<ModelEvent>>>) -> (Client, tempfile::TempDir, Id) {
    let root = tempfile::tempdir().unwrap();
    let model: Rc<dyn Model> = Rc::new(ScriptedModel(RefCell::new(script)));
    let tools = Tools::default();
    let mut config = Config::demo();
    config.agent.context_limit = 1_000_000;
    let client = start(
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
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
async fn wait(client: &Client, task: Id) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.tasks[&task].state.terminal()
                || (snapshot.tasks[&task].state == TaskState::AwaitingReview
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
    .await
    .unwrap()
}
