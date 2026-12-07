use futures_util::FutureExt;
use magumu_run_controller::collaboration::{Action, Budget};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

struct LocalModel {
    prefix: String,
    requests: RefCell<Vec<bool>>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let task = request
            .tools
            .iter()
            .any(|tool| tool.name == "task_complete");
        let mut requests = self.requests.borrow_mut();
        requests.push(task);
        let event = if task {
            ModelEvent::Call(ToolCall {
                id: format!("{}-{}", self.prefix, requests.len()),
                name: "task_complete".into(),
                arguments: json!({"summary": self.prefix}),
            })
        } else {
            ModelEvent::Text(self.prefix.clone())
        };
        let stop = self.stop.clone();
        Box::pin(async move {
            // 完成调用独占批次，普通会话只产生文本。
            for event in [event, ModelEvent::Finished] {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    sent = events.send(event) => { sent.map_err(|_| Error::Cancelled)?; }
                }
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Host {
    app: Option<Application>,
    client: Option<Client>,
    registrations: Vec<Registration>,
}

impl Host {
    async fn start(
        &mut self,
        root: &Path,
        model: Rc<LocalModel>,
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.app = Some(app.clone());
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join("attachments")),
        )?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        config.max_steps = Some(8);
        let models =
            BTreeMap::from([(model.prefix.clone(), model as Rc<dyn Model>)]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> (bool, bool, usize) {
        let client = match self.client.take() {
            Some(client) => matches!(
                tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                    .await,
                Ok(Ok(()))
            ),
            None => true,
        };
        self.registrations.clear();
        let (app, endpoints) = match self.app.take() {
            Some(app) => {
                let closed = matches!(
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        app.shutdown()
                    )
                    .await,
                    Ok(Ok(()))
                );
                if !closed {
                    app.cancellation().cancel();
                }
                (closed, app.executor().live_endpoints())
            }
            None => (true, 0),
        };
        (client, app, endpoints)
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn revoke_pending_tree_preserves_completed_descendant(prefix in "[a-z]{8,20}") {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(
            tokio::task::LocalSet::new().run_until(scenario(prefix)),
        );
    }
}

struct Evidence {
    worker: Id,
    coordinator: Id,
    group: Id,
    root: Id,
    child: Id,
    grandchild: Id,
    source: Snapshot,
    before: Snapshot,
    removed: Snapshot,
    rejected: Result<Id>,
    after_rejection: Snapshot,
    restored: Snapshot,
    recovered: Snapshot,
    first_close: (bool, bool, usize),
    calls: Vec<bool>,
}

async fn scenario(prefix: String) {
    let directory = tempfile::Builder::new().prefix(&prefix).tempdir().unwrap();
    let model = Rc::new(LocalModel {
        prefix: prefix.clone(),
        requests: RefCell::new(vec![]),
        stop: CancellationToken::new(),
    });
    let mut host = Host::default();
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(60),
        exercise(&mut host, directory.path(), &prefix, model.clone()),
    ))
    .catch_unwind()
    .await;
    // 先回收模型、Actor、注册作用域与 Application，再执行所有事实断言。
    model.stop.cancel();
    let closed = host.close().await;
    assert_eq!(closed, (true, true, 0));
    let evidence = match outcome {
        Ok(Ok(Ok(evidence))) => evidence,
        Ok(Ok(Err(error))) => panic!("撤员树构造失败: {error:?}"),
        Ok(Err(error)) => panic!("撤员树等待超时: {error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    };
    verify(evidence, &prefix, &model.requests.borrow());
}

fn idle(snapshot: &Snapshot) -> bool {
    // 根与孙任务故意留在队列，空闲只检查正在执行的任务。
    snapshot
        .agents
        .values()
        .all(|agent| agent.current.is_none())
        && snapshot
            .runs
            .values()
            .all(|run| run.state == RunState::Completed)
}

async fn wait(
    client: &Client,
    ready: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if ready(&snapshot) {
            return Ok(snapshot);
        }
        // 事件丢失时重新取快照；没有固定间隔轮询。
        loop {
            match events.recv().await {
                Ok(event) if event.sequence <= snapshot.sequence => continue,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => break,
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(Error::Interrupted);
                }
            }
        }
    }
}

async fn create_agent(
    client: &Client,
    root: &Path,
    prefix: &str,
    role: &str,
) -> Result<Id> {
    let agent = client
        .command(Command::CreateAgent {
            name: format!("{prefix}-{role}"),
            role: role.into(),
            model: prefix.into(),
            workspace: root.into(),
        })
        .await?;
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(agent),
            enabled: false,
        })
        .await?;
    Ok(agent)
}

async fn create_assigned_child(
    client: &Client,
    parent: Id,
    worker: Id,
    title: String,
) -> Result<Id> {
    let task = client
        .command(Command::CreateTask {
            title,
            acceptance: "保留真实完成与审查事实".into(),
            parent: Some(parent),
            dependencies: vec![],
        })
        .await?;
    client
        .command(Command::AssignTask {
            task,
            agent: worker,
            revision: 0,
        })
        .await?;
    Ok(task)
}

async fn exercise(
    host: &mut Host,
    directory: &Path,
    prefix: &str,
    model: Rc<LocalModel>,
) -> Result<Evidence> {
    let path = directory.join("revoke-tree.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host
        .start(directory, model.clone(), journal, snapshot)
        .await?;
    let coordinator =
        create_agent(&client, directory, prefix, "reviewer").await?;
    let worker =
        create_agent(&client, directory, prefix, "implementer").await?;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: format!("{prefix}-group"),
            coordinator,
            members: vec![worker],
            budget: Budget::default(),
        }))
        .await?;
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-source"),
            blocks: vec![],
            mentions: vec![],
            reply_to: None,
        }))
        .await?;
    let source = wait(&client, |snapshot| {
        snapshot.turns.len() == 1 && idle(snapshot)
    })
    .await?;
    let root = client
        .command(Command::Collaborate(Action::CreateTask {
            group,
            source: message,
            title: format!("{prefix}-root"),
            acceptance: prefix.into(),
            budget: TaskBudget {
                max_model_requests: Some(8),
                max_tool_calls: Some(8),
                ..Default::default()
            },
            dependencies: vec![],
            assignee: Some(worker),
            reviewer: None,
            start: false,
        }))
        .await?;
    let child =
        create_assigned_child(&client, root, worker, format!("{prefix}-child"))
            .await?;
    let assigned = client.snapshot().await?;
    client
        .command(Command::StartAssignedTask {
            task: child,
            revision: assigned.tasks[&child].revision,
        })
        .await?;
    let finished = wait(&client, |snapshot| {
        snapshot.tasks[&child].state == TaskState::AwaitingReview
            && idle(snapshot)
    })
    .await?;
    client
        .command(Command::Accept {
            task: child,
            revision: finished.tasks[&child].revision,
        })
        .await?;
    let grandchild = create_assigned_child(
        &client,
        child,
        worker,
        format!("{prefix}-grandchild"),
    )
    .await?;
    let before = client.snapshot().await?;
    let revision = before
        .collaboration
        .groups
        .iter()
        .find(|entry| entry.id == group)
        .ok_or_else(|| Error::Protocol("群组创建回执缺少对应事实".into()))?
        .revision;
    client
        .command(Command::Collaborate(Action::RemoveMember {
            group,
            revision,
            agent: worker,
        }))
        .await?;
    // 撤员事务结束即取一次快照，直接检验取消结果。
    let removed = client.snapshot().await?;
    let rejected = client
        .command(Command::Cancel {
            task: child,
            revision: removed.tasks[&child].revision,
            cascade: true,
        })
        .await;
    let after_rejection = client.durable_snapshot().await?;
    drop(client);
    let first_close = host.close().await;
    let calls = model.requests.borrow().clone();
    let (journal, restored) = Journal::open(&path)?;
    let recovered_client = host
        .start(directory, model, journal, restored.clone())
        .await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recovered = recovered_client.snapshot().await?;
    Ok(Evidence {
        worker,
        coordinator,
        group,
        root,
        child,
        grandchild,
        source,
        before,
        removed,
        rejected,
        after_rejection,
        restored,
        recovered,
        first_close,
        calls,
    })
}

fn frozen(snapshot: &Snapshot, child: Id) -> Vec<u8> {
    let task = &snapshot.tasks[&child];
    let metadata = &snapshot.task_metadata[&child];
    serde_json::to_vec(
        &json!({"completion": task.completion, "artifact": metadata.artifact,
        "usage": task.usage, "reviews": metadata.reviews}),
    )
    .unwrap()
}

fn facts(snapshot: &Snapshot) -> Value {
    json!({"tasks": snapshot.tasks, "metadata": snapshot.task_metadata, "collaboration": snapshot.collaboration,
        "runs": snapshot.runs, "turns": snapshot.turns, "tools": snapshot.tools,
        "queues": snapshot.agents.iter().map(|(id, agent)| (*id, &agent.queue)).collect::<BTreeMap<_, _>>()})
}

fn verify(evidence: Evidence, prefix: &str, calls: &[bool]) {
    let Evidence {
        worker,
        coordinator,
        group,
        root,
        child,
        grandchild,
        source,
        before,
        removed,
        rejected,
        after_rejection,
        restored,
        recovered,
        first_close,
        calls: before_restore,
    } = evidence;
    assert_eq!(first_close, (true, true, 0));
    assert_ne!(coordinator, worker);
    assert!(source.tasks.is_empty());
    assert_eq!(source.runs.len(), 1);
    let source_run = source.runs.values().next().unwrap();
    assert_eq!(source_run.agent, coordinator);
    assert_eq!(source_run.state, RunState::Completed);
    assert_eq!(before.tasks.len(), 3);
    assert_eq!(before.tasks[&child].parent, Some(root));
    assert_eq!(before.tasks[&grandchild].parent, Some(child));
    assert_eq!(before.tasks[&child].state, TaskState::Completed);
    assert_eq!(before.tasks[&child].attempts.len(), 1);
    let run = &before.runs[&before.tasks[&child].attempts[0]];
    assert_eq!(
        (run.task, run.agent, run.subject),
        (child, worker, ExecutionSubject::Task(child))
    );
    assert_eq!(run.state, RunState::Completed);
    let completion = before.tasks[&child].completion.as_ref().unwrap();
    assert_eq!(completion.lease, run.lease);
    assert_eq!(before.task_metadata[&child].artifact, Some(run.lease));
    let reviews = &before.task_metadata[&child].reviews;
    assert_eq!(reviews.len(), 1);
    assert!(reviews[0].verdict.accepted);
    assert!(!reviews[0].automatic);
    let tool = before.tools.iter().find(|tool| tool.run == run.id).unwrap();
    assert_eq!(before.tools.len(), 1);
    assert_eq!(tool.name, "task_complete");
    assert_eq!(tool.arguments, json!({"summary": prefix}));
    assert!(tool.error.is_none());
    assert_eq!(tool.output.as_ref().unwrap()["state"], "CompletionRecorded");
    assert_eq!(before.tasks[&child].usage.model_requests, 1);
    assert_eq!(before.tasks[&child].usage.tool_calls, 1);
    assert_eq!(before.agents[&worker].queue.len(), 2);
    for task in [root, grandchild] {
        assert_eq!(before.tasks[&task].state, TaskState::Queued);
        assert_eq!(before.tasks[&task].assigned, Some(worker));
        assert!(before.agents[&worker].queue.contains(&task));
        assert!(!before.task_metadata[&task].started);
        assert!(before.tasks[&task].attempts.is_empty());
        // 撤员终止待运行节点，已经确认的子任务事实保持原样。
        assert_eq!(
            removed.tasks[&task].state,
            TaskState::Cancelled,
            "撤员必须取消待运行任务 {task}"
        );
        assert!(!removed.agents[&worker].queue.contains(&task));
        assert!(removed.tasks[&task].attempts.is_empty());
        assert_eq!(
            serde_json::to_value(&removed.tasks[&task].usage).unwrap(),
            serde_json::to_value(&before.tasks[&task].usage).unwrap()
        );
    }
    assert!(removed.agents[&worker].queue.is_empty());
    let members = &removed
        .collaboration
        .groups
        .iter()
        .find(|entry| entry.id == group)
        .unwrap()
        .members;
    assert!(
        !members
            .iter()
            .any(|member| { member.agent == worker && member.effective() })
    );
    assert_eq!(removed.tasks[&child].state, TaskState::Completed);
    assert_eq!(frozen(&removed, child), frozen(&before, child));
    assert_eq!(removed.runs.len(), 2);
    assert_eq!(removed.turns.len(), 1);
    assert!(idle(&removed));
    assert!(matches!(
        rejected,
        Err(Error::TaskCompletionRejected(
            TaskCompletionRejection::AlreadyCompleted
        ))
    ));
    assert_eq!(facts(&after_rejection), facts(&removed));
    assert_eq!(facts(&restored), facts(&removed));
    assert_eq!(facts(&recovered), facts(&removed));
    assert_eq!(before_restore, vec![false, true]);
    assert_eq!(calls, &[false, true]);
}
