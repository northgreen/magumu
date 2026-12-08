use futures_util::FutureExt;
use magumu_run_controller::collaboration::{
    Action, Budget, Failure, Mention, Principal, TaskOperation,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct LocalModel {
    prefix: String,
    requests: RefCell<Vec<bool>>,
    review_requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let review = request.tools.iter().any(|t| t.name == "task_review");
        let task = request.tools.iter().any(|t| t.name == "task_complete");
        if review {
            self.review_requests.borrow_mut().push(request);
        }
        let mut requests = self.requests.borrow_mut();
        requests.push(task);
        let id = format!("{}-{}", self.prefix, requests.len());
        let event = if review {
            ModelEvent::Call(ToolCall {
                id,
                name: "task_review".into(),
                arguments: json!({"accepted": true, "reason": self.prefix}),
            })
        } else if task {
            ModelEvent::Call(ToolCall {
                id,
                name: "task_complete".into(),
                arguments: json!({"summary": self.prefix}),
            })
        } else {
            ModelEvent::Text(self.prefix.clone())
        };
        let stop = self.stop.clone();
        Box::pin(async move {
            for event in [event, ModelEvent::Finished] {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    sent = events.send(event) => {
                        sent.map_err(|_| Error::Cancelled)?;
                    }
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
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join(format!("{}-files", model.prefix))),
        )?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn explicit_group_task_checkpoint_run_and_restore(
        prefix in "[a-z]{8,20}",
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(scenario(prefix, false)),
            );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn selected_group_reviewer_accepts_real_artifact(
        prefix in "[a-z]{8,20}",
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(scenario(prefix, true)),
            );
    }
}

async fn scenario(prefix: String, review: bool) {
    let root = tempfile::Builder::new().prefix(&prefix).tempdir().unwrap();
    let model = Rc::new(LocalModel {
        prefix: prefix.clone(),
        requests: RefCell::new(vec![]),
        review_requests: RefCell::new(vec![]),
        stop: CancellationToken::new(),
    });
    let mut host = Host::default();
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(20),
        async {
            if review {
                exercise_review(&mut host, root.path(), &prefix, model.clone())
                    .await
            } else {
                exercise(&mut host, root.path(), &prefix, model.clone()).await
            }
        },
    ))
    .catch_unwind()
    .await;
    if !matches!(&outcome, Ok(Ok(Ok(()))))
        && let Some(client) = host.client.as_ref()
        && let Ok(Ok(snapshot)) =
            tokio::time::timeout(Duration::from_secs(1), client.snapshot())
                .await
    {
        eprintln!(
            "任务失败现场 tasks={:?}; metadata={:?}; tools={:?}",
            snapshot.tasks, snapshot.task_metadata, snapshot.tools
        );
    }
    model.stop.cancel();
    let closed = host.close().await;
    assert_eq!(closed, (true, true, 0));
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => panic!("group task failed: {error:?}"),
        Ok(Err(error)) => panic!("group task timed out: {error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn budget() -> TaskBudget {
    TaskBudget {
        max_model_requests: Some(3),
        max_tool_calls: Some(2),
        ..Default::default()
    }
}

fn create(group: Id, source: Id, agent: Id, prefix: &str) -> Action {
    Action::CreateTask {
        group,
        source,
        title: format!("{prefix}-task"),
        acceptance: format!("{prefix}-acceptance"),
        budget: budget(),
        dependencies: vec![],
        assignee: Some(agent),
        reviewer: None,
        start: false,
    }
}

async fn control(
    client: &Client,
    group: Id,
    task: Id,
    revision: u64,
    operation: TaskOperation,
) -> Result<Id> {
    client
        .command(Command::Collaborate(Action::ControlTask {
            group,
            task,
            revision,
            operation,
        }))
        .await
}

async fn wait(
    client: &Client,
    ready: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    loop {
        let snapshot = client.snapshot().await?;
        if ready(&snapshot) {
            return Ok(snapshot);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn idle(snapshot: &Snapshot) -> bool {
    snapshot
        .agents
        .values()
        .all(|a| a.current.is_none() && a.queue.is_empty())
        && snapshot
            .runs
            .values()
            .all(|run| matches!(run.state, RunState::Completed))
}

fn facts(snapshot: &Snapshot) -> Value {
    json!({"tasks": snapshot.tasks, "metadata": snapshot.task_metadata,
        "links": snapshot.collaboration.tasks})
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    prefix: &str,
    model: Rc<LocalModel>,
) -> Result<()> {
    let path = root.join(format!("{prefix}.jsonl"));
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, model.clone(), journal, snapshot).await?;
    let agent = client
        .command(Command::CreateAgent {
            name: format!("{prefix}-agent"),
            role: "implementer".into(),
            model: prefix.into(),
            workspace: root.into(),
        })
        .await?;
    // Current review policy is approval.yolo; keep manual acceptance active.
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(agent),
            enabled: false,
        })
        .await?;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: format!("{prefix}-group"),
            coordinator: agent,
            members: vec![agent],
            budget: Budget::default(),
        }))
        .await?;
    let source = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-source"),
            blocks: vec![],
            mentions: vec![Mention::Agent { agent }],
            reply_to: None,
        }))
        .await?;
    let mentioned = wait(&client, |s| s.turns.len() == 1 && idle(s)).await?;
    assert!(mentioned.tasks.is_empty());
    assert!(mentioned.task_metadata.is_empty());
    assert!(mentioned.collaboration.tasks.is_empty());
    assert_eq!(&*model.requests.borrow(), &[false]);
    let turn = mentioned.turns.values().next().unwrap();
    assert_eq!(turn.execution.state, TaskState::Completed);
    assert_eq!(turn.execution.assigned, Some(agent));
    let task = client
        .command(Command::Collaborate(create(group, source, agent, prefix)))
        .await?;
    let queued = client.snapshot().await?;
    assert_eq!(queued.tasks.len(), 1);
    assert_eq!(queued.tasks[&task].state, TaskState::Queued);
    assert!(!queued.task_metadata[&task].started);
    assert!(queued.tasks[&task].attempts.is_empty());
    assert_eq!(queued.tasks[&task].usage.model_requests, 0);
    assert_eq!(&*model.requests.borrow(), &[false]);
    let first = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str::<Snapshot>(line).unwrap())
        .find(|s| s.tasks.contains_key(&task))
        .unwrap();
    assert_eq!(facts(&first), facts(&queued));
    let link = &first.collaboration.tasks[0];
    assert_eq!((link.group, link.task, link.source), (group, task, source));
    assert_eq!(link.author, Principal::User);
    assert_eq!(first.tasks[&task].budget, budget());
    assert_eq!(
        first.tasks[&task].acceptance,
        format!("{prefix}-acceptance")
    );
    assert!(!first.task_metadata[&task].started);
    reject_foreign_and_stale(
        &client, group, source, agent, task, prefix, &queued,
    )
    .await?;
    control(
        &client,
        group,
        task,
        queued.tasks[&task].revision,
        TaskOperation::Start,
    )
    .await?;
    let finished = wait(&client, |s| {
        matches!(
            s.tasks[&task].state,
            TaskState::AwaitingReview | TaskState::Completed
        ) && idle(s)
    })
    .await?;
    check_run(&finished, task, agent, prefix);
    if finished.tasks[&task].state == TaskState::AwaitingReview {
        control(
            &client,
            group,
            task,
            finished.tasks[&task].revision,
            TaskOperation::Accept,
        )
        .await?;
    }
    let settled = client.snapshot().await?;
    assert_eq!(settled.tasks[&task].state, TaskState::Completed);
    assert_eq!(settled.tasks.len(), 1);
    assert_eq!(settled.collaboration.tasks.len(), 1);
    assert_eq!(settled.task_metadata[&task].reviews.len(), 1);
    assert!(settled.task_metadata[&task].reviews[0].verdict.accepted);
    assert!(!settled.task_metadata[&task].reviews[0].automatic);
    let read = client
        .command(Command::Collaborate(Action::Read {
            group,
            after: None,
            limit: 10,
        }))
        .await?;
    assert_eq!(read, group);
    assert_eq!(settled.collaboration.tasks[0].task, settled.tasks[&task].id);
    assert_eq!(host.close().await, (true, true, 0));
    let calls = model.requests.borrow().clone();
    assert_eq!(calls.iter().filter(|task| !**task).count(), 1);
    assert_eq!(calls.iter().filter(|task| **task).count(), 1);
    let (journal, restored) = Journal::open(&path)?;
    assert_eq!(facts(&restored), facts(&settled));
    let recovered = host.start(root, model.clone(), journal, restored).await?;
    recovered.snapshot().await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let observed = recovered.snapshot().await?;
    assert_eq!(&*model.requests.borrow(), &calls);
    assert_eq!(facts(&observed), facts(&settled));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn reject_foreign_and_stale(
    client: &Client,
    group: Id,
    source: Id,
    agent: Id,
    task: Id,
    prefix: &str,
    queued: &Snapshot,
) -> Result<()> {
    let other = client
        .command(Command::Collaborate(Action::Create {
            name: format!("{prefix}-other"),
            coordinator: agent,
            members: vec![agent],
            budget: Budget::default(),
        }))
        .await?;
    let missing = client
        .command(Command::Collaborate(create(other, source, agent, prefix)))
        .await;
    assert!(matches!(
        missing,
        Err(Error::Collaboration(Failure::UnknownMessage { .. }))
    ));
    let foreign = control(
        client,
        other,
        task,
        queued.tasks[&task].revision,
        TaskOperation::Start,
    )
    .await;
    assert!(matches!(foreign, Err(Error::PermissionDenied(_))));
    let revision = queued.tasks[&task].revision;
    assert!(revision > 0);
    let stale =
        control(client, group, task, revision - 1, TaskOperation::Start).await;
    assert!(matches!(stale, Err(Error::Conflict { .. })));
    assert_eq!(facts(&client.snapshot().await?), facts(queued));
    Ok(())
}

fn check_run(snapshot: &Snapshot, task: Id, agent: Id, prefix: &str) {
    assert_eq!(snapshot.tasks.len(), 1);
    let record = &snapshot.tasks[&task];
    assert_eq!(record.attempts.len(), 1);
    assert!(record.dependencies.is_empty());
    assert_eq!(record.parent, None);
    let run = &snapshot.runs[&record.attempts[0]];
    assert_eq!(
        (run.task, run.agent, run.lease),
        (task, agent, record.lease)
    );
    assert_eq!(run.subject, ExecutionSubject::Task(task));
    assert_eq!(run.state, RunState::Completed);
    let completion = record.completion.as_ref().unwrap();
    assert_eq!(completion.lease, run.lease);
    assert_eq!(snapshot.task_metadata[&task].artifact, Some(run.lease));
    assert!(snapshot.task_metadata[&task].started);
    let tools: Vec<_> = snapshot
        .tools
        .iter()
        .filter(|tool| tool.run == run.id)
        .collect();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "task_complete");
    assert_eq!(tools[0].arguments, json!({"summary": prefix}));
    assert!(tools[0].error.is_none());
    let output = tools[0].output.as_ref().unwrap();
    assert_eq!(output["state"], "CompletionRecorded");
    assert_eq!(output["task"], json!(task));
    assert_eq!(output["run"], json!(run.id));
    assert_eq!(output["lease"], json!(run.lease));
    assert_eq!(record.usage.model_requests, 1);
    assert_eq!(record.usage.tool_calls, 1);
}

async fn exercise_review(
    host: &mut Host,
    root: &Path,
    prefix: &str,
    model: Rc<LocalModel>,
) -> Result<()> {
    let path = root.join(format!("{prefix}-review.jsonl"));
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, model.clone(), journal, snapshot).await?;
    let mut agents = Vec::new();
    for label in ["executor", "reviewer"] {
        // The existing implementer role also receives host-bound review tools.
        let agent = client
            .command(Command::CreateAgent {
                name: format!("{prefix}-{label}"),
                role: "implementer".into(),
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
        agents.push(agent);
    }
    let (executor, reviewer) = (agents[0], agents[1]);
    assert_ne!(executor, reviewer);
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: format!("{prefix}-review-group"),
            coordinator: executor,
            members: agents,
            budget: Budget::default(),
        }))
        .await?;
    let source = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-review-source"),
            blocks: vec![],
            mentions: vec![],
            reply_to: None,
        }))
        .await?;
    let before = wait(&client, idle).await?;
    assert!(before.tasks.is_empty());
    assert!(before.collaboration.tasks.is_empty());
    assert_eq!(*model.requests.borrow(), vec![false]);
    let mut action = create(group, source, executor, prefix);
    if let Action::CreateTask {
        reviewer, start, ..
    } = &mut action
    {
        *reviewer = Some(executor);
        *start = true;
    }
    let rejected = client.command(Command::Collaborate(action.clone())).await;
    assert!(matches!(rejected, Err(Error::InvalidArguments(_))));
    assert_eq!(facts(&client.snapshot().await?), facts(&before));
    assert_eq!(*model.requests.borrow(), vec![false]);
    if let Action::CreateTask {
        reviewer: selected, ..
    } = &mut action
    {
        *selected = Some(reviewer);
    }
    let task = client.command(Command::Collaborate(action)).await?;
    let settled = wait(&client, |s| {
        s.tasks[&task].state == TaskState::Completed && idle(s)
    })
    .await?;
    check_review(&settled, group, source, task, executor, reviewer, prefix);
    assert_eq!(model.review_requests.borrow().len(), 1);
    assert!(
        model.review_requests.borrow()[0]
            .tools
            .iter()
            .any(|tool| tool.name == "task_review")
    );
    assert_eq!(model.requests.borrow().len(), 3);
    assert_eq!(host.close().await, (true, true, 0));
    let (journal, restored) = Journal::open(&path)?;
    assert_eq!(facts(&restored), facts(&settled));
    check_review(&restored, group, source, task, executor, reviewer, prefix);
    drop(journal);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_review(
    snapshot: &Snapshot,
    group: Id,
    source: Id,
    original: Id,
    executor: Id,
    reviewer: Id,
    prefix: &str,
) {
    assert_eq!(snapshot.agents.len(), 2);
    assert_eq!(snapshot.tasks.len(), 2);
    assert_eq!(snapshot.collaboration.tasks.len(), 2);
    let metadata = &snapshot.task_metadata[&original];
    assert!(metadata.review_task.is_none());
    let completed_reviews: Vec<_> = snapshot
        .task_metadata
        .iter()
        .filter(|(_, metadata)| {
            metadata
                .review_of
                .as_ref()
                .is_some_and(|binding| binding.task == original)
        })
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(completed_reviews.len(), 1);
    let review = completed_reviews[0];
    assert_ne!(review, original);
    let artifact = snapshot.tasks[&original].completion.as_ref().unwrap().lease;
    assert_eq!(metadata.artifact, Some(artifact));
    assert_eq!(snapshot.tasks[&original].lease, artifact);
    assert_eq!(snapshot.tasks[&original].state, TaskState::Completed);
    assert_eq!(snapshot.tasks[&original].assigned, Some(executor));
    assert_eq!(snapshot.tasks[&original].budget, budget());
    let record = &snapshot.tasks[&review];
    assert_eq!(record.assigned, Some(reviewer));
    assert_eq!(record.state, TaskState::Completed);
    assert_eq!(record.parent, Some(original));
    let binding = snapshot.task_metadata[&review].review_of.as_ref().unwrap();
    assert_eq!(
        (binding.task, binding.artifact, binding.executor),
        (original, artifact, executor)
    );
    assert!(snapshot.task_metadata[&review].review_task.is_none());
    assert!(snapshot.task_metadata[&review].reviews.is_empty());
    let selected = snapshot
        .collaboration
        .tasks
        .iter()
        .find(|link| link.task == original)
        .unwrap();
    let linked = snapshot
        .collaboration
        .tasks
        .iter()
        .find(|link| link.task == review)
        .unwrap();
    assert_eq!(
        (selected.group, selected.source, selected.reviewer),
        (group, source, Some(reviewer))
    );
    assert_eq!(
        (linked.group, linked.source, linked.reviewer),
        (group, source, None)
    );
    assert_eq!(record.attempts.len(), 1);
    let run = &snapshot.runs[&record.attempts[0]];
    assert_eq!(
        (run.task, run.agent, run.lease),
        (review, reviewer, record.lease)
    );
    assert_eq!(run.subject, ExecutionSubject::Task(review));
    assert_eq!(run.state, RunState::Completed);
    assert_eq!(metadata.reviews.len(), 1);
    let verdict = &metadata.reviews[0];
    assert!(verdict.automatic);
    assert_eq!(verdict.reviewer, Some(reviewer));
    assert_eq!(verdict.run, Some(run.id));
    assert_eq!(verdict.artifact, artifact);
    assert!(verdict.verdict.accepted);
    assert_eq!(verdict.verdict.reason, prefix);
    let tools: Vec<_> = snapshot
        .tools
        .iter()
        .filter(|tool| tool.name == "task_review")
        .collect();
    assert_eq!(tools.len(), 1);
    assert_eq!((tools[0].run, tools[0].agent), (run.id, reviewer));
    assert_eq!(tools[0].state, "completed");
    assert!(tools[0].error.is_none());
    assert_eq!(
        tools[0].arguments,
        json!({"accepted": true, "reason": prefix})
    );
    let output = tools[0].output.as_ref().unwrap();
    assert_eq!(output["state"], "ReviewRecorded");
    assert_eq!(output["task"], json!(review));
    assert_eq!(output["run"], json!(run.id));
    assert_eq!(output["lease"], json!(run.lease));
}
