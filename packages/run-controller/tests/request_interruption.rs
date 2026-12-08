//! 活动请求被插话取消后，同一 Run 保留正文、用量及持久历史。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration,
};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio_util::sync::CancellationToken;

struct InterruptedRequest {
    partial: String,
    completion: String,
    replay: Option<ModelReplay>,
    calls: Vec<ToolCall>,
    path: PathBuf,
    entered: Rc<Notify>,
    cancelled: Rc<Notify>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
    continuation_checkpoint: Rc<RefCell<Option<Snapshot>>>,
    usage: ModelUsage,
}

impl Model for InterruptedRequest {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.requests.borrow().is_empty();
        self.requests.borrow_mut().push(request);
        let partial = self.partial.clone();
        let completion = self.completion.clone();
        let replay = self.replay.clone();
        let calls = self.calls.clone();
        let entered = self.entered.clone();
        let cancelled = self.cancelled.clone();
        let path = self.path.clone();
        let checkpoint = self.continuation_checkpoint.clone();
        let usage = self.usage.clone();
        Box::pin(async move {
            if first {
                emit(&events, ModelEvent::Text(partial)).await?;
                for call in calls {
                    emit(&events, ModelEvent::Call(call)).await?;
                }
                if let Some(replay) = replay {
                    emit(&events, ModelEvent::Replay(replay)).await?;
                }
                entered.notify_one();
                cancel.cancelled().await;
                cancelled.notify_one();
                emit(&events, ModelEvent::UsageDetails(usage)).await?;
                return emit(&events, ModelEvent::Finished).await;
            }
            // 在下一请求入口读取已写盘事实，核对持久确认先于准入。
            let contents = std::fs::read_to_string(path)?;
            let last = contents.lines().last().ok_or_else(|| {
                Error::Protocol("续请求入口缺少 Journal 检查点".into())
            })?;
            *checkpoint.borrow_mut() = Some(serde_json::from_str(last)?);
            emit(&events, ModelEvent::Text(completion)).await?;
            emit(&events, ModelEvent::Finished).await
        })
    }
}

async fn emit(
    events: &mpsc::Sender<ModelEvent>,
    event: ModelEvent,
) -> Result<()> {
    events.send(event).await.map_err(|_| Error::Cancelled)
}

struct Observation {
    snapshot: Snapshot,
    agent: Id,
    run: Id,
    turn: Id,
    interjection: Id,
}

async fn next_event(events: &mut broadcast::Receiver<Event>) -> Result<()> {
    events.recv().await.map(|_| ()).map_err(|error| {
        Error::Protocol(format!("插话观察事件流失败：{error}"))
    })
}

async fn observe(
    client: &Client,
    root: &std::path::Path,
    prefix: &str,
    entered: &Notify,
    cancelled: &Notify,
    agent_slot: &mut Option<Id>,
) -> Result<Observation> {
    // 订阅先于首条消息，快照检查与事件等待共用此接收器。
    let mut events = client.subscribe();
    let agent = client
        .command(Command::CreateAgent {
            name: prefix.into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await?;
    *agent_slot = Some(agent);
    let send = |suffix: &str| Command::SendMessage {
        agent,
        text: format!("{prefix}{suffix}"),
        blocks: vec![],
    };
    client.command(send("主线")).await?;
    entered.notified().await;
    let (run, turn) = loop {
        let snapshot = client.snapshot().await?;
        if let Some(run) = snapshot.runs.values().find(|run| {
            run.agent == agent && run.text == format!("{prefix}部分正文")
        }) {
            break (run.id, run.task);
        }
        next_event(&mut events).await?;
    };
    let interjection = client.command(send("插话")).await?;
    cancelled.notified().await;
    loop {
        let snapshot = client.snapshot().await?;
        let state = &snapshot.agents[&agent];
        if state.current.is_none() && state.queue.is_empty() {
            return Ok(Observation {
                snapshot,
                agent,
                run,
                turn,
                interjection,
            });
        }
        next_event(&mut events).await?;
    }
}

fn payload_calls(prefix: &str, with_payload: bool) -> Vec<ToolCall> {
    if !with_payload {
        return vec![];
    }
    (0..2)
        .map(|index| ToolCall {
            id: format!("{prefix}-call-{index}"),
            name: "tools.list".into(),
            arguments: serde_json::json!({}),
        })
        .collect()
}

fn payload_replay(prefix: &str, with_payload: bool) -> Option<ModelReplay> {
    with_payload.then(|| ModelReplay {
        domain: format!("{prefix}-domain"),
        items: vec![serde_json::json!({
            "type": "reasoning",
            "prefix": prefix,
        })],
        summary: vec![format!("{prefix}推理摘要")],
    })
}

fn original_content(message: &Message) -> &str {
    match message.content.split_once('\n') {
        Some((source, body))
            if source.starts_with("[source session=")
                && source.ends_with(']') =>
        {
            body
        }
        _ => &message.content,
    }
}

fn assert_message_payload(
    messages: &[Message],
    prefix: &str,
    with_payload: bool,
) {
    let calls = payload_calls(prefix, with_payload);
    let assistant = messages
        .iter()
        .find(|message| {
            message.role == "assistant"
                && original_content(message) == format!("{prefix}部分正文")
        })
        .expect("原部分助手消息须保留");
    assert_eq!(assistant.calls, calls, "完整调用须保持原序和参数");
    assert_eq!(assistant.replay, payload_replay(prefix, with_payload));
    for message in messages
        .iter()
        .filter(|message| message.role == "assistant" && message != &assistant)
    {
        assert!(message.calls.is_empty());
        assert!(message.replay.is_none());
    }
    let replies = messages
        .iter()
        .filter(|message| message.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), calls.len());
    let error_reply = serde_json::to_string(&serde_json::json!({
        "ok": false,
        "error": Error::RequestInterrupted,
    }))
    .expect("中断回执可序列化");
    for (reply, call) in replies.iter().zip(&calls) {
        assert_eq!(reply.call_id.as_deref(), Some(call.id.as_str()));
        assert_eq!(
            replies
                .iter()
                .filter(|other| other.call_id == reply.call_id)
                .count(),
            1,
            "每个调用须有唯一回执"
        );
        assert_eq!(original_content(reply), error_reply);
        assert!(reply.blocks.is_empty(), "中断工具须没有成功附件输出");
        assert!(reply.calls.is_empty());
        assert!(reply.replay.is_none());
    }
}

fn assert_payload(
    snapshot: &Snapshot,
    seen: &Observation,
    prefix: &str,
    with_payload: bool,
) {
    let session = snapshot.agents[&seen.agent].session;
    let messages = &snapshot.sessions[&session].messages;
    assert_message_payload(messages, prefix, with_payload);
    let calls = payload_calls(prefix, with_payload);
    assert_eq!(snapshot.tools.len(), calls.len());
    for (tool, call) in snapshot.tools.iter().zip(&calls) {
        assert_eq!(tool.id, call.id);
        assert_eq!(tool.run, seen.run);
        assert_eq!(tool.agent, seen.agent);
        assert_eq!(tool.name, call.name);
        assert_eq!(tool.arguments, call.arguments);
        assert_eq!(tool.error, Some(Error::RequestInterrupted));
        assert!(tool.output.is_none(), "原工具须没有实际成功输出");
    }
    for reply in messages.iter().filter(|message| message.role == "tool") {
        assert_eq!(reply.run, Some(seen.run));
    }
}

fn assert_history(
    snapshot: &Snapshot,
    seen: &Observation,
    prefix: &str,
    with_payload: bool,
) {
    assert_payload(snapshot, seen, prefix, with_payload);
    assert_eq!(snapshot.runs.len(), 1, "插话须沿用原 Run");
    assert_eq!(snapshot.turns.len(), 1, "插话须沿用原会话轮次");
    let run = &snapshot.runs[&seen.run];
    assert_eq!(run.subject, ExecutionSubject::ConversationTurn(seen.turn));
    assert_eq!(run.state, RunState::Completed);
    assert_eq!(run.requests.len(), 2);
    assert_eq!(run.requests[0].failure, Some(Error::RequestInterrupted));
    assert!(run.requests[1].failure.is_none());
    assert!(run.error.is_none(), "原 Run 须成功完成：{:?}", run.error);
    let turn = &snapshot.turns[&seen.turn];
    assert_eq!(turn.execution.attempts, vec![seen.run]);
    assert_eq!(turn.execution.state, TaskState::Completed);
    let session = snapshot.agents[&seen.agent].session;
    let messages = &snapshot.sessions[&session].messages;
    let dialogue = messages
        .iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .map(|message| (message.role.clone(), message.content.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        dialogue,
        vec![
            ("user".into(), format!("{prefix}主线")),
            ("assistant".into(), format!("{prefix}部分正文")),
            ("user".into(), format!("{prefix}插话")),
            ("assistant".into(), format!("{prefix}完成")),
        ]
    );
    for message in messages
        .iter()
        .filter(|message| message.role == "assistant")
    {
        assert_eq!(message.run, Some(seen.run));
    }
    assert_eq!(snapshot.interjections.len(), 1);
    let input = &snapshot.interjections[0];
    assert_eq!(input.id, seen.interjection);
    assert_eq!(input.run, Some(seen.run));
    assert!(input.delivered);
    assert!(!input.withdrawn);
}

async fn observe_recovery(client: &Client) -> Result<Snapshot> {
    let mut events = client.subscribe();
    // 持久快照往返确认恢复 Actor 已就绪，再留出有界调度观察期。
    client.durable_snapshot().await?;
    let until = tokio::time::Instant::now() + Duration::from_millis(200);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(until) => break,
            result = next_event(&mut events) => result?,
        }
    }
    client.durable_snapshot().await
}

async fn restart_and_observe(
    journal: Journal,
    snapshot: Snapshot,
    config: AgentSettings,
    model: Rc<dyn Model>,
) -> Snapshot {
    let app = Application::new();
    let mut client = None;
    let observed = tokio::time::timeout(Duration::from_secs(1), async {
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        client = Some(
            start_in_application(
                app.clone(),
                config,
                BTreeMap::from([("test".into(), model)]),
                Tools::in_application(app.clone()),
                journal,
                snapshot,
            )?
            .client,
        );
        observe_recovery(
            client
                .as_ref()
                .ok_or_else(|| Error::Protocol("恢复协调器缺失".into()))?,
        )
        .await
    })
    .await;
    if !matches!(&observed, Ok(Ok(_))) {
        app.cancellation().cancel();
    }
    let closed = match &client {
        Some(client) => Some(
            tokio::time::timeout(Duration::from_secs(1), client.shutdown())
                .await,
        ),
        None => None,
    };
    if matches!(&closed, Some(Err(_)) | Some(Ok(Err(_)))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(1), app.shutdown()).await;
    drop(client);
    app_closed
        .expect("恢复应用须及时排空")
        .expect("恢复应用关闭成功");
    if let Some(closed) = closed {
        closed
            .expect("恢复协调器须及时排空")
            .expect("恢复协调器关闭成功");
    }
    observed
        .expect("恢复观察须在一秒内完成")
        .expect("恢复调度观察成功")
}

async fn scenario(prefix: String, with_payload: bool) {
    // 首轮观察十秒、排空七秒，真实恢复观察及排空另限三秒。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let root = tempfile::tempdir().expect("创建隔离目录");
    let path = root.path().join("journal.jsonl");
    let (journal, snapshot) = Journal::open(&path).expect("打开临时 Journal");
    let entered = Rc::new(Notify::new());
    let cancelled = Rc::new(Notify::new());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let checkpoint = Rc::new(RefCell::new(None));
    let usage = ModelUsage {
        input: prefix.chars().count() as u64,
        output: format!("{prefix}部分正文").chars().count() as u64,
        cache_read: None,
        cache_write: None,
        reasoning: None,
    };
    let model: Rc<dyn Model> = Rc::new(InterruptedRequest {
        partial: format!("{prefix}部分正文"),
        completion: format!("{prefix}完成"),
        replay: payload_replay(&prefix, with_payload),
        calls: payload_calls(&prefix, with_payload),
        path: path.clone(),
        entered: entered.clone(),
        cancelled: cancelled.clone(),
        requests: requests.clone(),
        continuation_checkpoint: checkpoint.clone(),
        usage: usage.clone(),
    });
    let app = Application::new();
    let started = tokio::time::timeout_at(deadline, app.start())
        .await
        .map_err(|_| Error::Protocol("应用启动超时".into()))
        .and_then(|result| {
            result.map_err(|error| Error::Protocol(error.to_string()))
        });
    let mut config = AgentSettings::demo();
    config.context_limit = 1_000_000;
    let tools = Tools::in_application(app.clone());
    let mut agent = None;
    let client = started
        .and_then(|()| {
            start_in_application(
                app.clone(),
                config.clone(),
                BTreeMap::from([("test".into(), model.clone())]),
                tools,
                journal,
                snapshot,
            )
        })
        .map(|started| started.client);
    let observation = match &client {
        Ok(client) => tokio::time::timeout_at(
            deadline,
            observe(
                client,
                root.path(),
                &prefix,
                &entered,
                &cancelled,
                &mut agent,
            ),
        )
        .await
        .map_err(|_| {
            Error::Protocol("10 秒内未观察到请求取消及最终空闲".into())
        })
        .and_then(|result| result),
        Err(error) => Err(error.clone()),
    };
    // 所有运行期错误先走取消与应用排空，随后才进行断言。
    let cancelled_cleanup = if let (Ok(client), Some(agent)) = (&client, agent)
    {
        if observation.is_err() {
            Some(
                tokio::time::timeout(
                    Duration::from_secs(1),
                    client.command(Command::CancelCurrent { agent }),
                )
                .await
                .map_err(|_| Error::Protocol("取消命令超时".into()))
                .and_then(|result| result.map(|_| ())),
            )
        } else {
            None
        }
    } else {
        None
    };
    if matches!(&cancelled_cleanup, Some(Err(_))) {
        app.cancellation().cancel();
    }
    let closed = match &client {
        Ok(client) => Some(
            tokio::time::timeout(Duration::from_secs(3), client.shutdown())
                .await,
        ),
        Err(_) => None,
    };
    if matches!(&closed, Some(Err(_)) | Some(Ok(Err(_)))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(3), app.shutdown()).await;
    drop(client);
    app_closed.expect("应用须排空").expect("应用关闭成功");
    if let Some(closed) = closed {
        closed.expect("协调器须排空").expect("协调器关闭成功");
    }
    if let Some(cancelled_cleanup) = cancelled_cleanup {
        cancelled_cleanup.expect("失败后须明确取消当前 Run");
    }
    let seen = observation.expect("插话须取消本次请求并在原 Run 继续");
    assert_history(&seen.snapshot, &seen, &prefix, with_payload);
    let session = seen.snapshot.agents[&seen.agent].session;
    let count = {
        let sent = requests.borrow();
        assert_eq!(sent.len(), 2, "仅发送原请求与同 Run 续请求");
        assert!(sent[0].tools.iter().any(|tool| tool.name == "tools.list"));
        assert_eq!(
            sent[0]
                .messages
                .iter()
                .filter(|message| {
                    message.role == "user"
                        && message.content == format!("{prefix}插话")
                })
                .count(),
            0
        );
        let continuation = sent[1]
            .messages
            .iter()
            .filter(|message| {
                matches!(message.role.as_str(), "user" | "assistant")
            })
            .filter_map(|message| {
                // 请求还含运行时提示；原文投影由来源头明确标识，正文逐字核对。
                let (source, body) = message.content.split_once('\n')?;
                (source.starts_with("[source session=")
                    && source.ends_with(']'))
                .then(|| (message.role.clone(), body.to_owned()))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            continuation,
            vec![
                ("user".into(), format!("{prefix}主线")),
                ("assistant".into(), format!("{prefix}部分正文")),
                ("user".into(), format!("{prefix}插话")),
            ]
        );
        assert_message_payload(&sent[1].messages, &prefix, with_payload);
        let durable_snapshot = checkpoint.borrow().clone();
        let durable =
            durable_snapshot.as_ref().expect("续请求前须有持久检查点");
        let run = &durable.runs[&seen.run];
        assert_eq!(durable.runs.len(), 1);
        assert_eq!(durable.turns.len(), 1);
        assert_eq!(run.requests.len(), 2);
        assert_eq!(run.requests[0].failure, Some(Error::RequestInterrupted));
        assert_payload(durable, &seen, &prefix, with_payload);
        let payload_messages = |snapshot: &Snapshot| {
            snapshot.sessions[&session]
                .messages
                .iter()
                .filter(|message| {
                    message.role == "tool"
                        || (message.role == "assistant"
                            && message.content == format!("{prefix}部分正文"))
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(payload_messages(durable), payload_messages(&seen.snapshot));
        assert_eq!(durable.tools, seen.snapshot.tools);
        assert_eq!(run.requests[0].usage.as_ref(), Some(&usage));
        assert_eq!(run.input_tokens, usage.input);
        assert_eq!(run.output_tokens, usage.output);
        assert!(
            durable.sessions[&session].messages.iter().any(|message| {
                message.role == "assistant"
                    && message.content == format!("{prefix}部分正文")
                    && message.run == Some(seen.run)
            }),
            "续请求准入前须持久确认原部分助手正文"
        );
        sent.len()
    };
    let (journal, recovered) =
        Journal::open(&path).expect("关闭后重开 Journal");
    assert_history(&recovered, &seen, &prefix, with_payload);
    assert_eq!(recovered.tools, seen.snapshot.tools);
    assert_eq!(
        recovered.sessions[&session].messages,
        seen.snapshot.sessions[&session].messages
    );
    assert_eq!(
        recovered.runs[&seen.run].requests[0].usage.as_ref(),
        Some(&usage)
    );
    let resumed = restart_and_observe(journal, recovered, config, model).await;
    assert_history(&resumed, &seen, &prefix, with_payload);
    assert_eq!(resumed.tools, seen.snapshot.tools);
    assert_eq!(
        resumed.sessions[&session].messages,
        seen.snapshot.sessions[&session].messages
    );
    assert_eq!(
        resumed.runs[&seen.run].requests[0].usage.as_ref(),
        Some(&usage)
    );
    let (_journal, reopened) =
        Journal::open(&path).expect("恢复应用关闭后再次重开 Journal");
    assert_history(&reopened, &seen, &prefix, with_payload);
    assert_eq!(reopened.tools, seen.snapshot.tools);
    assert_eq!(
        reopened.sessions[&session].messages,
        seen.snapshot.sessions[&session].messages
    );
    assert_eq!(requests.borrow().len(), count, "恢复须保持零新增模型请求");
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4,
        max_shrink_iters: 0,
        ..ProptestConfig::default()
    })]
    #[test]
    fn send_message_interrupts_request_and_resumes_same_run_durably(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().expect("创建本地运行时");
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            tokio::time::timeout(Duration::from_secs(40), async {
                scenario(prefix.clone(), false).await;
                scenario(prefix, true).await;
            })
            .await
            .expect("两个场景须在四十秒内完成");
        }));
    }
}
