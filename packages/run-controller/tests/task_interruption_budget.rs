//! 真实任务插话保留首请求费用，续请求由宿主预算裁决。
use futures_util::FutureExt;
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

struct LocalModel {
    prefix: String,
    usage: [ModelUsage; 2],
    requests: Rc<RefCell<Vec<ModelRequest>>>,
    cancels: RefCell<Vec<CancellationToken>>,
    entered: Rc<Notify>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let index = self.requests.borrow().len();
        let task_completion = request
            .tools
            .iter()
            .any(|tool| tool.name == "task_complete");
        self.requests.borrow_mut().push(request);
        self.cancels.borrow_mut().push(cancel.clone());
        let usage = self.usage[index.min(1)].clone();
        let prefix = self.prefix.clone();
        let stop = self.stop.clone();
        let first = index == 0;
        let entered = self.entered.clone();
        Box::pin(async move {
            for event in [
                ModelEvent::UsageDetails(usage),
                ModelEvent::Text(format!(
                    "{prefix}-{}",
                    if first {
                        "partial"
                    } else if task_completion {
                        "complete"
                    } else {
                        "independent"
                    }
                )),
            ] {
                events.send(event).await.map_err(|_| Error::Cancelled)?;
            }
            if first {
                entered.notify_one();
                tokio::select! {
                    _ = cancel.cancelled() => {},
                    _ = stop.cancelled() => {},
                }
                // 专属中断类型仅由宿主签发。
                return Err(Error::Cancelled);
            }
            if task_completion {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: format!("{prefix}-complete-call"),
                        name: "task_complete".into(),
                        arguments: json!({"summary": prefix}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}

#[derive(Default)]
struct Host {
    app: Option<Application>,
    client: Option<Client>,
}

impl Host {
    async fn start(
        &mut self,
        model: Rc<LocalModel>,
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.app = Some(app.clone());
        app.start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        config.max_steps = Some(4);
        config.resources.filesystem_floor_bytes =
            std::num::NonZeroU64::new(1).unwrap();
        let client = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([("local".into(), model as Rc<dyn Model>)]),
            Tools::in_application(app),
            journal,
            snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> (bool, bool, usize) {
        let client_closed = match self.client.take() {
            Some(client) => matches!(tokio::time::timeout(
                Duration::from_secs(3), client.shutdown(),
            ).await, Ok(Ok(()))),
            None => true,
        };
        let Some(app) = self.app.take() else {
            return (client_closed, true, 0);
        };
        if !client_closed {
            app.cancellation().cancel();
        }
        let app_closed = matches!(
            tokio::time::timeout(Duration::from_secs(3), app.shutdown(),).await,
            Ok(Ok(()))
        );
        if !app_closed {
            app.cancellation().cancel();
        }
        (client_closed, app_closed, app.executor().live_endpoints())
    }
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

// 固定业务事实逐字比较，省略请求工具 Schema 与系统提示词。
fn facts(s: &Snapshot) -> Value {
    let runs: Vec<_> = s
        .runs
        .values()
        .map(|r| {
            let requests: Vec<_> = r.requests.iter().map(|q| json!({
            "model": q.model, "failure": q.failure, "usage": q.usage,
            "finish": q.finish,
        })).collect();
            json!({"id": r.id, "agent": r.agent, "task": r.task,
            "subject": r.subject, "lease": r.lease, "state": r.state,
            "error": r.error, "text": r.text, "requests": requests,
            "input": r.input_tokens, "output": r.output_tokens})
        })
        .collect();
    let history: Vec<_> = s
        .sessions
        .values()
        .map(|session| {
            json!({"id": session.id,
            "messages": session.messages})
        })
        .collect();
    json!({"tasks": s.tasks, "metadata": s.task_metadata,
        "runs": runs, "history": history, "tools": s.tools,
        "interjections": s.interjections})
}

fn budget_error(error: &Option<Error>) -> bool {
    matches!(
        error,
        Some(Error::TaskBudgetExceeded(
            TaskBudgetDimension::ModelRequests
        ))
    )
}

fn check(
    s: &Snapshot,
    model: &LocalModel,
    ids: [Id; 4],
    limit: u64,
    reserved: &TaskUsage,
) {
    let [agent, task, run_id, input] = ids;
    let prefix = &model.prefix;
    assert_eq!(s.tasks.len(), 1);
    assert_eq!(s.runs.len(), if limit == 1 { 2 } else { 1 });
    assert_eq!(s.turns.len(), if limit == 1 { 1 } else { 0 });
    let task = &s.tasks[&task];
    let run = &s.runs[&run_id];
    assert_eq!(task.attempts, vec![run_id]);
    assert_eq!(run.subject, ExecutionSubject::Task(task.id));
    assert_eq!(
        (run.task, run.agent, run.lease),
        (task.id, agent, task.lease)
    );
    assert!(task.parent.is_none());
    assert_eq!(task.title, format!("{prefix}-root"));
    assert_eq!(task.acceptance, format!("{prefix}-acceptance"));
    assert_eq!(
        task.budget,
        TaskBudget {
            max_model_requests: Some(limit),
            ..Default::default()
        }
    );
    assert_eq!(run.requests.len(), limit as usize);
    assert!(matches!(
        run.requests[0].failure,
        Some(Error::RequestInterrupted)
    ));
    assert!(run.requests[0].usage.as_ref() == Some(&model.usage[0]));
    assert!(model.cancels.borrow()[0].is_cancelled());
    assert_eq!(model.requests.borrow().len(), 2);
    assert_eq!(task.usage.model_requests, limit);
    assert!(task.usage.input_tokens >= reserved.input_tokens);
    assert!(task.usage.output_tokens >= reserved.output_tokens);
    assert_eq!(s.interjections.len(), 1);
    let interjection = &s.interjections[0];
    assert_eq!(
        (interjection.id, interjection.agent, interjection.run),
        (input, agent, Some(run_id))
    );
    assert_eq!(interjection.session, s.agents[&agent].session);
    assert!(interjection.delivered && !interjection.withdrawn);
    assert_eq!(interjection.text, format!("{prefix}-interj"));
    assert!(interjection.blocks.is_empty());
    let history = &s.sessions[&interjection.session].messages;
    let business: Vec<_> = history
        .iter()
        .filter(|m| m.content.starts_with(prefix))
        .map(|m| (m.role.as_str(), m.content.clone()))
        .collect();
    let mut expected = vec![
        ("user", format!("{prefix}-root")),
        ("assistant", format!("{prefix}-partial")),
        ("user", format!("{prefix}-interj")),
    ];
    if limit == 1 {
        assert_eq!(task.state, TaskState::Failed);
        assert!(budget_error(&task.error) && budget_error(&run.error));
        // 准入拒绝发生在新请求登记之前，原Task不生成第二条请求记录。
        assert_eq!(run.requests.len(), 1);
        assert!(task.completion.is_none());
        assert!(s.tools.is_empty());
        assert_eq!(task.usage.tool_calls, 0);
        assert_eq!(task.usage.input_tokens, reserved.input_tokens);
        assert_eq!(task.usage.output_tokens, reserved.output_tokens);
        // 原Run结束后剩余项按工作流转普通消息，原Task预算保持耗尽事实。
        let turn = &s.turns[&input];
        assert_eq!(turn.execution.state, TaskState::Completed);
        assert_eq!(turn.execution.attempts.len(), 1);
        let independent = &s.runs[&turn.execution.attempts[0]];
        assert_eq!(
            independent.subject,
            ExecutionSubject::ConversationTurn(input)
        );
        assert_eq!(independent.agent, agent);
        assert_eq!(independent.state, RunState::Completed);
        assert!(independent.error.is_none());
        assert_eq!(independent.requests.len(), 1);
        assert!(
            independent.requests[0].usage.as_ref() == Some(&model.usage[1])
        );
        assert_eq!(
            (independent.input_tokens, independent.output_tokens),
            (model.usage[1].input, model.usage[1].output)
        );
        assert!(
            !model.requests.borrow()[1]
                .tools
                .iter()
                .any(|tool| tool.name == "task_complete")
        );
        expected.push(("assistant", format!("{prefix}-independent")));
    } else {
        assert_eq!(task.state, TaskState::AwaitingReview);
        assert_eq!(run.state, RunState::Completed);
        assert!(task.error.is_none() && run.error.is_none());
        assert!(run.requests[1].failure.is_none());
        assert!(run.requests[1].usage.as_ref() == Some(&model.usage[1]));
        expected.push(("assistant", format!("{prefix}-complete")));
        let requests = model.requests.borrow();
        let replay: Vec<_> = requests[1]
            .messages
            .iter()
            .filter_map(|message| {
                let body = message
                    .content
                    .split_once('\n')
                    .filter(|(header, _)| {
                        header.starts_with("[source session=")
                    })
                    .map_or(message.content.as_str(), |(_, body)| body);
                body.starts_with(prefix)
                    .then(|| (message.role.as_str(), body.to_owned()))
            })
            .collect();
        assert_eq!(replay, expected[..3]);
        assert_eq!(task.usage.tool_calls, 1);
        assert_eq!(s.tools.len(), 1);
        let tool = &s.tools[0];
        assert_eq!((tool.run, tool.agent), (run_id, agent));
        assert_eq!(tool.name, "task_complete");
        assert_eq!(tool.state, "completed");
        assert!(tool.error.is_none());
        assert_eq!(tool.arguments, json!({"summary": prefix}));
        let output = tool.output.as_ref().unwrap();
        assert_eq!(output["state"], "CompletionRecorded");
        assert_eq!(output["task"], json!(task.id));
        assert_eq!(output["run"], json!(run_id));
        assert_eq!(output["lease"], json!(run.lease));
        let completion = task.completion.as_ref().unwrap();
        assert_eq!(
            (completion.agent, completion.run, completion.lease),
            (agent, run_id, run.lease)
        );
        assert_eq!(completion.summary, *prefix);
    }
    assert_eq!(business, expected);
    let actual_input: u64 =
        model.usage[..limit as usize].iter().map(|u| u.input).sum();
    let actual_output: u64 =
        model.usage[..limit as usize].iter().map(|u| u.output).sum();
    assert_eq!(
        (run.input_tokens, run.output_tokens),
        (actual_input, actual_output)
    );
    assert!(task.usage.input_tokens >= actual_input);
    assert!(task.usage.output_tokens >= actual_output);
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    model: Rc<LocalModel>,
    limit: u64,
) -> Result<()> {
    let prefix = &model.prefix;
    let path = root.join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(model.clone(), journal, snapshot).await?;
    let agent = client
        .command(Command::CreateAgent {
            name: prefix.clone(),
            role: "implementer".into(),
            model: "local".into(),
            workspace: root.into(),
        })
        .await?;
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(agent),
            enabled: false,
        })
        .await?;
    let task = client
        .command(Command::StartTask {
            agent,
            title: format!("{prefix}-root"),
            acceptance: format!("{prefix}-acceptance"),
            budget: TaskBudget {
                max_model_requests: Some(limit),
                ..Default::default()
            },
            blocks: vec![],
        })
        .await?;
    model.entered.notified().await;
    let received = wait(&client, |s| {
        s.runs.values().any(|r| {
            r.task == task
                && r.text == format!("{prefix}-partial")
                && r.requests
                    .first()
                    .is_some_and(|q| q.usage.as_ref() == Some(&model.usage[0]))
        })
    })
    .await?;
    let run = received.tasks[&task].attempts[0];
    let reserved = received.tasks[&task].usage.clone();
    assert_eq!(reserved.model_requests, 1);
    let input = client
        .command(Command::SendMessage {
            agent,
            text: format!("{prefix}-interj"),
            blocks: vec![],
        })
        .await?;
    assert_ne!(input, task);
    let settled = wait(&client, |s| {
        let owner = &s.agents[&agent];
        owner.current.is_none()
            && owner.queue.is_empty()
            && s.tasks.get(&task).is_some_and(|t| {
                t.state
                    == if limit == 1 {
                        TaskState::Failed
                    } else {
                        TaskState::AwaitingReview
                    }
            })
    })
    .await?;
    let ids = [agent, task, run, input];
    check(&settled, &model, ids, limit, &reserved);
    assert_eq!(host.close().await, (true, true, 0));
    let (journal, restored) = Journal::open(&path)?;
    assert!(facts(&restored) == facts(&settled), "Journal业务事实一致");
    check(&restored, &model, ids, limit, &reserved);
    let calls = model.requests.borrow().len();
    let recovered = host.start(model.clone(), journal, restored).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let observed = recovered.snapshot().await?;
    assert_eq!(model.requests.borrow().len(), calls);
    assert!(facts(&observed) == facts(&settled), "恢复无模型或工具重放");
    Ok(())
}

async fn scenario(prefix: String, input: u64, output: u64) {
    for limit in [1, 2] {
        let root = tempfile::tempdir().unwrap();
        let usage = |input, output| ModelUsage {
            input,
            output,
            cache_read: None,
            cache_write: None,
            reasoning: None,
        };
        let model = Rc::new(LocalModel {
            prefix: prefix.clone(),
            usage: [usage(input, output), usage(input + 1, output + 1)],
            requests: Rc::new(RefCell::new(vec![])),
            cancels: RefCell::new(vec![]),
            entered: Rc::new(Notify::new()),
            stop: CancellationToken::new(),
        });
        let mut host = Host::default();
        let outcome = AssertUnwindSafe(tokio::time::timeout(
            Duration::from_secs(20),
            exercise(&mut host, root.path(), model.clone(), limit),
        ))
        .catch_unwind()
        .await;
        model.stop.cancel();
        let closed = host.close().await;
        assert_eq!(closed, (true, true, 0));
        match outcome {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => panic!("业务错误 kind={}", error.kind()),
            Ok(Err(_)) => panic!("预算分支超时 limit={limit}"),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn interruption_preserves_task_budget(
        prefix in "[a-z]{8,20}", input in 1u64..32, output in 1u64..16,
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new()
                    .run_until(scenario(prefix, input, output)),
            );
    }
}
