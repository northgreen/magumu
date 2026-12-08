use futures_util::FutureExt;
use magumu_run_controller::collaboration::{
    Action, Budget, Mention, Principal,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    panic::AssertUnwindSafe,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct LocalModel {
    source: Rc<Cell<Option<(Id, Id, Id)>>>,
    source_ready: Rc<tokio::sync::Notify>,
    final_sent: Rc<tokio::sync::Notify>,
    prefix: String,
    depth: usize,
    client: Rc<RefCell<Option<Client>>>,
    handled_runs: Rc<RefCell<BTreeSet<Id>>>,
    requests: Rc<Cell<usize>>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let source = self.source.clone();
        let source_ready = self.source_ready.clone();
        let final_sent = self.final_sent.clone();
        let current = request
            .messages
            .iter()
            .rev()
            .find_map(|message| message.run)
            .expect("真实模型请求保留来源Run");
        let task = request
            .tools
            .iter()
            .any(|tool| tool.name == "task_complete");
        let handled = self.handled_runs.clone();
        let prefix = self.prefix.clone();
        let depth = self.depth;
        let stop = self.stop.clone();
        self.requests.set(self.requests.get() + 1);
        Box::pin(async move {
            let generate = async {
                while source.get().is_none() {
                    source_ready.notified().await;
                }
                let (group, message, agent) = source.get().unwrap();
                // 每个Run最多创建一次子Task，完成调用另批次提交。
                let first = handled.borrow_mut().insert(current);
                let mut calls = Vec::new();
                let index = handled.borrow().len() - 1;
                if first && index < depth {
                    let action = Action::CreateTask {
                        group,
                        source: message,
                        title: format!("{prefix}-{index}"),
                        acceptance: format!("{prefix}-{index}"),
                        budget: budget(),
                        dependencies: vec![],
                        assignee: Some(agent),
                        reviewer: None,
                        start: true,
                    };
                    calls.push(ToolCall {
                        id: format!("{prefix}-create-{current}"),
                        name: "group.manage".into(),
                        arguments: serde_json::to_value(action).unwrap(),
                    });
                }
                // 完成调用独占批次，创建子Task的回执确认后再结束当前Task。
                if calls.is_empty() && task {
                    calls.push(ToolCall {
                        id: format!("{prefix}-complete-{current}"),
                        name: "task_complete".into(),
                        arguments: json!({"summary": format!("{prefix}-{index}")}),
                    });
                }
                if calls.is_empty() {
                    events
                        .send(ModelEvent::Text(prefix))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
                for call in calls {
                    events
                        .send(ModelEvent::Call(call))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
                events
                    .send(ModelEvent::Finished)
                    .await
                    .map_err(|_| Error::Cancelled)?;
                if task && index == depth {
                    final_sent.notify_one();
                }
                Ok(())
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => Err(Error::Cancelled),
                _ = cancel.cancelled() => Err(Error::Cancelled),
                result = generate => result,
            }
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
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join("attachments")),
        )?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        // 深链负载固定为真实Task调用，临时盘提醒由资源回归单独覆盖。
        config.resources.filesystem_floor_bytes =
            std::num::NonZeroU64::new(1).unwrap();
        let models = BTreeMap::from([(
            model.prefix.clone(),
            model.clone() as Rc<dyn Model>,
        )]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        *model.client.borrow_mut() = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> (bool, bool, usize) {
        let client = match self.client.take() {
            Some(client) => matches!(tokio::time::timeout(
                Duration::from_secs(2), client.shutdown(),
            ).await, Ok(Ok(()))),
            None => true,
        };
        self.registrations.clear();
        let (app, endpoints) = match self.app.take() {
            Some(app) => {
                let closed = matches!(
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        app.shutdown(),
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

fn budget() -> TaskBudget {
    TaskBudget {
        max_model_requests: Some(128),
        max_input_tokens: None,
        max_output_tokens: None,
        max_tool_calls: Some(128),
    }
}

fn idle(snapshot: &Snapshot) -> bool {
    snapshot
        .agents
        .values()
        .all(|agent| agent.current.is_none() && agent.queue.is_empty())
        && snapshot
            .runs
            .values()
            .all(|run| matches!(run.state, RunState::Completed))
}

fn facts(snapshot: &Snapshot) -> Value {
    json!({
        "tasks": snapshot.tasks,
        "metadata": snapshot.task_metadata,
        "links": snapshot.collaboration.tasks,
        "messages": snapshot.collaboration.messages,
        "runs": snapshot.runs,
    })
}

fn check_chain(snapshot: &Snapshot, model: &LocalModel, agent: Id) {
    let depth = model.depth;
    assert_eq!(snapshot.tasks.len(), depth);
    assert_eq!(snapshot.task_metadata.len(), depth);
    assert_eq!(snapshot.collaboration.tasks.len(), depth);
    assert_eq!(snapshot.collaboration.messages.len(), 1);
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.runs.len(), depth + 1);
    assert_eq!(model.handled_runs.borrow().len(), depth + 1);
    assert!(idle(snapshot));
    let message = &snapshot.collaboration.messages[0];
    assert_eq!(message.author, Principal::User);
    assert_eq!(message.root, message.id);
    let root = snapshot.turns.values().next().unwrap();
    assert_eq!(root.execution.attempts.len(), 1);
    let mut previous_run = root.execution.attempts[0];
    let mut parent = None;
    let mut unique = BTreeSet::new();
    // 来源Run与父Task重叠，覆盖旧版递归后再次遍历父链的路径。
    for (index, link) in snapshot.collaboration.tasks.iter().enumerate() {
        assert!(unique.insert(link.task));
        assert_eq!((link.group, link.source), (message.group, message.id));
        assert_eq!(link.reviewer, None);
        assert_eq!(
            link.author,
            Principal::Agent {
                agent,
                run: previous_run
            }
        );
        let task = &snapshot.tasks[&link.task];
        assert_eq!(task.parent, parent);
        assert_eq!(task.assigned, Some(agent));
        assert_eq!(task.title, format!("{}-{index}", model.prefix));
        assert_eq!(task.acceptance, task.title);
        assert_eq!(task.state, TaskState::AwaitingReview);
        assert_eq!(task.budget, budget());
        assert!(task.dependencies.is_empty());
        assert!(task.authority.is_some());
        assert!(task.ceiling.is_some());
        assert!(task.handoff_ceilings.is_empty());
        assert_eq!(task.attempts.len(), 1);
        let run = &snapshot.runs[&task.attempts[0]];
        assert_eq!((run.agent, run.task), (agent, task.id));
        assert_eq!(run.subject, ExecutionSubject::Task(task.id));
        assert_eq!(run.lease, task.lease);
        assert_eq!(task.completion.as_ref().unwrap().lease, run.lease);
        let metadata = &snapshot.task_metadata[&task.id];
        assert_eq!(metadata.creator, Some(agent));
        assert!(metadata.started);
        assert_eq!(metadata.artifact, Some(run.lease));
        assert!(
            metadata
                .review_blocked
                .as_ref()
                .is_some_and(|s| !s.is_empty())
        );
        assert!(metadata.review_task.is_none());
        assert!(metadata.review_of.is_none());
        assert!(metadata.reviews.is_empty());
        let remaining = (depth - index) as u64;
        assert!((remaining..=128).contains(&task.usage.model_requests));
        assert!((2 * remaining - 1..=128).contains(&task.usage.tool_calls));
        previous_run = run.id;
        parent = Some(task.id);
    }
    assert_eq!(snapshot.tools.len(), 2 * depth);
    for tool in &snapshot.tools {
        assert!(tool.error.is_none(), "工具失败：{tool:?}");
        assert!(model.handled_runs.borrow().contains(&tool.run));
    }
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    model: Rc<LocalModel>,
) -> Result<()> {
    let path = root.join("permission-depth.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, model.clone(), journal, snapshot).await?;
    let agent = client
        .command(Command::CreateAgent {
            name: format!("{}-agent", model.prefix),
            role: "implementer".into(),
            model: model.prefix.clone(),
            workspace: root.into(),
        })
        .await?;
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(agent),
            enabled: true,
        })
        .await?;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: format!("{}-group", model.prefix),
            coordinator: agent,
            members: vec![agent],
            budget: Budget::default(),
        }))
        .await?;
    let source = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{}-source", model.prefix),
            blocks: vec![],
            mentions: vec![Mention::Agent { agent }],
            reply_to: None,
        }))
        .await?;
    model.source.set(Some((group, source, agent)));
    model.source_ready.notify_one();
    // 生成期间只等待最后一批，避免逐事件读取完整快照干扰深链负载。
    model.final_sent.notified().await;
    let mut events = client.subscribe();
    let settled = loop {
        let snapshot = client.snapshot().await?;
        if snapshot.tasks.len() == model.depth
            && idle(&snapshot)
            && snapshot.tasks.values().all(|task| {
                task.state == TaskState::AwaitingReview
                    && snapshot
                        .task_metadata
                        .get(&task.id)
                        .is_some_and(|m| m.review_blocked.is_some())
            })
        {
            break snapshot;
        }
        match events.recv().await {
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(error) => return Err(Error::Protocol(error.to_string())),
        }
    };
    assert_eq!(settled.collaboration.messages[0].id, source);
    assert_eq!(settled.collaboration.messages[0].group, group);
    check_chain(&settled, &model, agent);
    assert_eq!(host.close().await, (true, true, 0));
    model.client.borrow_mut().take();
    let requests = model.requests.get();
    let (journal, restored) = Journal::open(&path)?;
    assert_eq!(facts(&restored), facts(&settled));
    let client = host.start(root, model.clone(), journal, restored).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let observed = client.snapshot().await?;
    assert_eq!(model.requests.get(), requests);
    assert_eq!(facts(&observed), facts(&settled));
    check_chain(&observed, &model, agent);
    Ok(())
}

async fn scenario(prefix: String, depth: usize) {
    let root = tempfile::Builder::new().prefix(&prefix).tempdir().unwrap();
    let model = Rc::new(LocalModel {
        source: Rc::new(Cell::new(None)),
        source_ready: Rc::new(tokio::sync::Notify::new()),
        final_sent: Rc::new(tokio::sync::Notify::new()),
        prefix,
        depth,
        client: Rc::new(RefCell::new(None)),
        handled_runs: Rc::new(RefCell::new(BTreeSet::new())),
        requests: Rc::new(Cell::new(0)),
        stop: CancellationToken::new(),
    });
    let mut host = Host::default();
    let started = Instant::now();
    // 固定时限仅防挂起，耗时只读输出，保留所有权限与成果断言。
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(60),
        exercise(&mut host, root.path(), model.clone()),
    ))
    .catch_unwind()
    .await;
    if !matches!(&outcome, Ok(Ok(Ok(()))))
        && let Some(client) = host.client.as_ref()
        && let Ok(Ok(snapshot)) =
            tokio::time::timeout(Duration::from_secs(1), client.snapshot())
                .await
    {
        let tasks = snapshot
            .tasks
            .values()
            .map(|task| (task.id, &task.state, &task.usage))
            .collect::<Vec<_>>();
        let tools = snapshot
            .tools
            .iter()
            .map(|tool| (&tool.id, &tool.name, &tool.state, &tool.error))
            .collect::<Vec<_>>();
        eprintln!("深链失败 tasks={tasks:?}; tools={tools:?}");
    }
    model.stop.cancel();
    let closed = host.close().await;
    model.client.borrow_mut().take();
    eprintln!("深链 depth={depth}, elapsed={:?}", started.elapsed());
    assert_eq!(closed, (true, true, 0));
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => panic!("深链执行失败：{error:?}"),
        Ok(Err(error)) => panic!("深链达到防挂时限：{error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn overlapping_group_source_and_parent_permission_depth(
        prefix in "[a-z]{8,20}", depth in 12usize..18,
    ) {
        if std::env::var_os("MAGUMU_PERF").is_some() {
            let _ = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_test_writer().try_init();
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(scenario(prefix, depth)),
            );
    }
}
