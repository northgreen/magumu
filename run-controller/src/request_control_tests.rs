//! 人工注入 Pending 许可，固定 Actor 对结束许可与输入的归属排序。
//! 模型仍在首请求内等待；这里仅验证原子排序，真实 Done 全链另测。
#[path = "request_settlement_tests.rs"]
mod settlement;
use crate::coordinator::ActorClient as Client;
use crate::*;
use crate::{
    coordinator::Input, request_control::Operation, runner::WorkerEvent,
};
use proptest::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Gates {
    entered: Notify,
    cancel_seen: Notify,
    cancelled: Cell<bool>,
    release: CancellationToken,
}

struct DelayedFirstRequest {
    prefix: String,
    gates: Rc<Gates>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
}

impl Model for DelayedFirstRequest {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.requests.borrow().is_empty();
        self.requests.borrow_mut().push(request);
        let gates = self.gates.clone();
        let text = format!(
            "{}{}",
            self.prefix,
            if first { "部分正文" } else { "完成" },
        );
        Box::pin(async move {
            emit(&events, ModelEvent::Text(text)).await?;
            if first {
                gates.entered.notify_one();
                tokio::select! {
                    _ = cancel.cancelled() => {
                        gates.cancelled.set(true);
                        gates.cancel_seen.notify_one();
                        // 观察取消后继续持有请求，直到测试明确释放。
                        gates.release.cancelled().await;
                    }
                    _ = gates.release.cancelled() => {}
                }
            }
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

#[derive(Clone, Copy)]
enum ActorOrder {
    MessageFirst,
    PermissionFirst,
}

struct Observation {
    held: Snapshot,
    completed: Snapshot,
    agent: Id,
    run: Id,
    turn: Id,
    message: Id,
    pending: bool,
    cancelled_while_held: bool,
}

async fn wait_snapshot(
    client: &Client,
    events: &mut broadcast::Receiver<Event>,
    ready: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    loop {
        let snapshot = client.snapshot().await?;
        if ready(&snapshot) {
            return Ok(snapshot);
        }
        events.recv().await.map_err(|error| {
            Error::Protocol(format!("Actor 排序观察事件失败：{error}"))
        })?;
    }
}

async fn pending_permission(client: &Client, run: Id) -> Result<bool> {
    let (reply, received) = oneshot::channel();
    client
        .tx
        .send(Input::Worker(WorkerEvent::RequestControl {
            run,
            operation: Operation::Pending { reply },
        }))
        .await
        .map_err(|_| Error::Protocol("Pending 输入通道关闭".into()))?;
    // 必须等 Actor 确认，再提交排序中的下一项。
    received
        .await
        .map_err(|_| Error::Protocol("Pending 回执通道关闭".into()))?
}

fn send_message(agent: Id, prefix: &str, suffix: &str) -> Command {
    Command::SendMessage {
        agent,
        text: format!("{prefix}{suffix}"),
        blocks: vec![],
    }
}

async fn ordered_input(
    client: &Client,
    run: Id,
    agent: Id,
    prefix: &str,
    order: ActorOrder,
) -> Result<(Id, bool)> {
    let command = send_message(agent, prefix, "后续输入");
    match order {
        ActorOrder::MessageFirst => {
            let message = client.command(command).await?;
            let pending = pending_permission(client, run).await?;
            Ok((message, pending))
        }
        ActorOrder::PermissionFirst => {
            let pending = pending_permission(client, run).await?;
            let message = client.command(command).await?;
            Ok((message, pending))
        }
    }
}

async fn observe(
    client: &Client,
    root: &Path,
    prefix: &str,
    gates: &Gates,
    order: ActorOrder,
) -> Result<Observation> {
    let mut events = client.subscribe();
    let agent = client
        .command(Command::CreateAgent {
            name: prefix.into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.into(),
        })
        .await?;
    let turn = client.command(send_message(agent, prefix, "主线")).await?;
    gates.entered.notified().await;
    let started = wait_snapshot(client, &mut events, |snapshot| {
        snapshot.runs.values().any(|run| {
            run.agent == agent && run.text == format!("{prefix}部分正文")
        })
    })
    .await?;
    let run = started
        .runs
        .values()
        .find(|run| run.agent == agent && run.task == turn)
        .ok_or_else(|| Error::Protocol("首轮缺少 Run".into()))?
        .id;
    let (message, pending) =
        ordered_input(client, run, agent, prefix, order).await?;
    if matches!(order, ActorOrder::MessageFirst) {
        gates.cancel_seen.notified().await;
    }
    let held = client.snapshot().await?;
    let cancelled_while_held = gates.cancelled.get();
    // 持久广播：清理或模型晚订阅也能收到首请求的释放许可。
    gates.release.cancel();
    let completed = wait_snapshot(client, &mut events, |snapshot| {
        snapshot.agents.get(&agent).is_some_and(|agent| {
            agent.current.is_none() && agent.queue.is_empty()
        })
    })
    .await?;
    Ok(Observation {
        held,
        completed,
        agent,
        run,
        turn,
        message,
        pending,
        cancelled_while_held,
    })
}

async fn scenario(prefix: String, order: ActorOrder) {
    let root = tempfile::tempdir().expect("创建隔离工作区");
    let gates = Rc::new(Gates::default());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let model: Rc<dyn Model> = Rc::new(DelayedFirstRequest {
        prefix: prefix.clone(),
        gates: gates.clone(),
        requests: requests.clone(),
    });
    let app = Application::new();
    let mut client = None;
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        // 精确历史断言隔离临时盘余量提醒，资源服务继续正常运行。
        config.resources.filesystem_floor_bytes =
            std::num::NonZeroU64::new(1).unwrap();
        let started = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([("test".into(), model)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )?
        .runtime;
        client = Some(started.clone());
        observe(&started, root.path(), &prefix, &gates, order).await
    })
    .await;

    // 超时与业务错误均先释放首请求、取消应用并排空，再检查结果。
    gates.release.cancel();
    if !matches!(&observed, Ok(Ok(_))) {
        app.cancellation().cancel();
    }
    let closed = match &client {
        Some(client) => Some(
            tokio::time::timeout(Duration::from_secs(3), client.shutdown())
                .await,
        ),
        None => None,
    };
    if matches!(&closed, Some(Err(_)) | Some(Ok(Err(_)))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(3), app.shutdown()).await;
    drop(client);
    app_closed.expect("应用须及时排空").expect("应用关闭成功");
    if let Some(closed) = closed {
        closed.expect("协调器须及时排空").expect("协调器关闭成功");
    }
    let seen = observed
        .expect("Actor 排序观察须在十秒内完成")
        .expect("Actor 排序观察成功");
    assert_held(&seen, order);
    assert_completed(&seen, &prefix, order);
    assert_eq!(requests.borrow().len(), 2, "恰好两次模型请求");
}

fn assert_held(seen: &Observation, order: ActorOrder) {
    let held = &seen.held;
    let run = &held.runs[&seen.run];
    assert_eq!(held.runs.len(), 1, "释放前仅有原 Run");
    assert_eq!(held.agents[&seen.agent].current, Some(seen.turn));
    assert_ne!(run.state, RunState::Completed, "原 Run 仍在模型内");
    assert_eq!(run.subject, ExecutionSubject::ConversationTurn(seen.turn));
    match order {
        ActorOrder::MessageFirst => {
            assert!(seen.pending, "插话先入队时 Pending 须为 true");
            assert!(seen.cancelled_while_held, "首请求须观察到取消");
            assert_eq!(held.turns.len(), 1);
            assert!(held.agents[&seen.agent].queue.is_empty());
            assert_eq!(held.interjections.len(), 1);
            let input = &held.interjections[0];
            assert_eq!(input.id, seen.message);
            assert_eq!(input.run, Some(seen.run));
            assert!(!input.delivered);
            assert!(!input.withdrawn);
        }
        ActorOrder::PermissionFirst => {
            assert!(!seen.pending, "结束许可先确认时须为 false");
            assert!(!seen.cancelled_while_held);
            assert!(held.interjections.is_empty());
            assert_eq!(held.turns.len(), 2);
            assert_eq!(held.agents[&seen.agent].queue, vec![seen.message]);
            let next = &held.turns[&seen.message].execution;
            assert_eq!(next.state, TaskState::Queued);
            assert!(next.attempts.is_empty());
        }
    }
}

fn assert_completed(seen: &Observation, prefix: &str, order: ActorOrder) {
    assert_completed_with_history(seen, prefix, order, &[]);
}

fn assert_completed_with_history(
    seen: &Observation,
    prefix: &str,
    order: ActorOrder,
    before: &[Message],
) {
    let snapshot = &seen.completed;
    let count = match order {
        ActorOrder::MessageFirst => 1,
        ActorOrder::PermissionFirst => 2,
    };
    assert_eq!(snapshot.runs.len(), count);
    assert_eq!(snapshot.turns.len(), count);
    for run in snapshot.runs.values() {
        assert_eq!(run.state, RunState::Completed);
        assert!(run.error.is_none(), "Run 失败：{:?}", run.error);
        let turn = &snapshot.turns[&run.task].execution;
        assert_eq!(run.subject, ExecutionSubject::ConversationTurn(turn.id));
        assert_eq!(turn.attempts, vec![run.id]);
        assert_eq!(turn.state, TaskState::Completed);
    }
    let expected_run = match order {
        ActorOrder::MessageFirst => {
            let input = &snapshot.interjections[0];
            assert_eq!(input.id, seen.message);
            assert_eq!(input.run, Some(seen.run));
            assert!(input.delivered);
            assert!(!input.withdrawn);
            seen.run
        }
        ActorOrder::PermissionFirst => {
            assert!(snapshot.interjections.is_empty());
            let next = &snapshot.turns[&seen.message].execution;
            assert_ne!(next.attempts[0], seen.run);
            next.attempts[0]
        }
    };
    let session = snapshot.agents[&seen.agent].session;
    let messages = &snapshot.sessions[&session].messages;
    let dialogue = messages
        .iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .map(|message| (message.role.as_str(), message.content.clone()))
        .collect::<Vec<_>>();
    let mut expected = before
        .iter()
        .map(|message| (message.role.as_str(), message.content.clone()))
        .collect::<Vec<_>>();
    expected.extend([
        ("user", format!("{prefix}主线")),
        ("assistant", format!("{prefix}部分正文")),
        ("user", format!("{prefix}后续输入")),
        ("assistant", format!("{prefix}完成")),
    ]);
    assert_eq!(dialogue, expected, "每条会话消息须按顺序恰好出现一次",);
    for message in messages
        .iter()
        .filter(|message| message.role == "assistant")
    {
        let run = if message.content == format!("{prefix}部分正文") {
            seen.run
        } else {
            expected_run
        };
        assert_eq!(message.run, Some(run));
    }
}

fn run_case(prefix: String, order: ActorOrder) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("创建本地运行时");
    runtime.block_on(
        tokio::task::LocalSet::new().run_until(scenario(prefix, order)),
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4,
        max_shrink_iters: 0,
        ..ProptestConfig::default()
    })]
    #[test]
    fn message_before_pending_stays_in_original_run(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        run_case(prefix, ActorOrder::MessageFirst);
    }

    #[test]
    fn pending_before_message_queues_new_conversation_turn(
        prefix in "[a-z一-龥]{1,20}",
    ) {
        run_case(prefix, ActorOrder::PermissionFirst);
    }
}
