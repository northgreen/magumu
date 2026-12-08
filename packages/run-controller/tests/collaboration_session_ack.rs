//! 会话排空、迟到确认与连续恢复的真实编排验证。
use futures_util::FutureExt;
use magumu_run_controller::collaboration::{
    Action, Budget, Delivery, DeliveryBlock, DeliveryState, Mention, Origin,
    Principal,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    panic::AssertUnwindSafe,
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Gates {
    ids: Cell<Option<(Id, Id)>>,
    ids_ready: Notify,
    old_entered: Notify,
    cancel_seen: Notify,
    release_old: Notify,
    new_entered: Notify,
    release_new: Notify,
}
struct AckModel {
    prefix: String,
    gates: Rc<Gates>,
    runs: RefCell<BTreeSet<Id>>,
    requests: Cell<usize>,
    stop: CancellationToken,
}
impl Model for AckModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.set(self.requests.get() + 1);
        let run = request
            .messages
            .iter()
            .rev()
            .filter(|m| m.role == "user")
            .find_map(|m| m.run);
        let first = run.is_some_and(|id| self.runs.borrow_mut().insert(id));
        let old = self.runs.borrow().len() == 1;
        let (gates, stop, prefix) =
            (self.gates.clone(), self.stop.clone(), self.prefix.clone());
        Box::pin(async move {
            if run.is_none() {
                return Err(Error::Protocol("模型输入缺少真实 Run".into()));
            }
            if !first {
                for event in [
                    ModelEvent::Text(format!("{prefix}-done")),
                    ModelEvent::Finished,
                ] {
                    events.send(event).await.map_err(|_| Error::Interrupted)?;
                }
                return Ok(());
            }
            let suffix = if old { "oldpartial" } else { "newpartial" };
            events
                .send(ModelEvent::Text(format!("{prefix}-{suffix}")))
                .await
                .map_err(|_| Error::Interrupted)?;
            if old {
                gates.old_entered.notify_one();
                tokio::select! {
                    _ = cancel.cancelled() => {},
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                }
                gates.cancel_seen.notify_one();
                gates.release_old.notified().await;
            } else {
                gates.new_entered.notify_one();
                tokio::select! {
                    _ = gates.release_new.notified() => {},
                    _ = stop.cancelled() => return Err(Error::Cancelled),
                }
            }
            if gates.ids.get().is_none() {
                gates.ids_ready.notified().await;
            }
            let (group, message) = gates
                .ids
                .get()
                .ok_or_else(|| Error::Protocol("群消息身份尚未设置".into()))?;
            // 旧生成刻意在取消后发送晚帧，由真实运行层拒绝副作用。
            let call = ToolCall {
                id: format!("{prefix}-{}-ack", if old { "old" } else { "new" }),
                name: "group.send".into(),
                arguments: serde_json::to_value(Action::Acknowledge {
                    group,
                    message,
                })?,
            };
            for event in [ModelEvent::Call(call), ModelEvent::Finished] {
                events.send(event).await.map_err(|_| Error::Interrupted)?;
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Host {
    application: Option<Application>,
    client: Option<Client>,
    registrations: Vec<Registration>,
}
type Closed = (
    std::result::Result<(), String>,
    std::result::Result<(), String>,
    usize,
);
impl Host {
    async fn start(
        &mut self,
        root: &Path,
        model: &Rc<AckModel>,
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.application = Some(app.clone());
        app.start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join("attachments")),
        )?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        config.resources.filesystem_floor_bytes = NonZeroU64::new(1).unwrap();
        let models =
            BTreeMap::from([("worker".into(), model.clone() as Rc<dyn Model>)]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }
    async fn close(&mut self) -> Closed {
        let client = if let Some(client) = self.client.take() {
            tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
        } else {
            Ok(())
        };
        self.registrations.clear();
        let (application, endpoints) = if let Some(app) =
            self.application.take()
        {
            let result =
                tokio::time::timeout(Duration::from_secs(2), app.shutdown())
                    .await;
            if result.is_err() {
                app.cancellation().cancel();
            }
            (
                result
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string())),
                app.executor().live_endpoints(),
            )
        } else {
            (Ok(()), 0)
        };
        (client, application, endpoints)
    }
}
fn check_closed(closed: Closed) {
    assert!(closed.0.is_ok(), "关闭 Client：{:?}", closed.0);
    assert!(closed.1.is_ok(), "关闭 Application：{:?}", closed.1);
    assert_eq!(closed.2, 0);
}
fn delivery(s: &Snapshot) -> &Delivery {
    assert_eq!(s.collaboration.messages.len(), 1);
    let deliveries = &s.collaboration.messages[0].deliveries;
    assert_eq!(deliveries.len(), 1);
    &deliveries[0]
}
fn facts(s: &Snapshot) -> Value {
    json!([
        s.collaboration,
        s.sessions,
        s.run_sessions,
        s.runs,
        s.turns,
        s.tools,
        s.tasks
    ])
}
async fn idle(client: &Client, turns: usize) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let s = client.snapshot().await?;
        if s.turns.len() == turns
            && s.agents
                .values()
                .all(|a| a.current.is_none() && a.queue.is_empty())
            && s.turns.values().all(|t| t.execution.state.terminal())
            && s.runs.values().all(|r| {
                matches!(
                    r.state,
                    RunState::Completed
                        | RunState::Failed
                        | RunState::Cancelled
                )
            })
        {
            return Ok(s);
        }
        match events.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(_) => return Err(Error::Interrupted),
        }
    }
}
fn run_of(s: &Snapshot) -> Id {
    let d = delivery(s);
    let turn = &s.turns[&d.input];
    assert_eq!(turn.session, d.session);
    assert_eq!(turn.execution.attempts.len(), 1);
    let run = turn.execution.attempts[0];
    assert_eq!(
        s.runs[&run].subject,
        ExecutionSubject::ConversationTurn(d.input)
    );
    run
}
async fn reject_clear(client: &Client, agent: Id) -> Result<()> {
    let before = client.snapshot().await?;
    assert_eq!(
        client.command(Command::ClearSession { agent }).await,
        Err(Error::InvalidTransition(
            "请等待活动 Run 排空后再清理会话".into()
        ))
    );
    let after = client.snapshot().await?;
    assert_eq!(before.agents[&agent].session, after.agents[&agent].session);
    assert_eq!(delivery(&before), delivery(&after));
    Ok(())
}
async fn reject_retry(client: &Client, action: &Action) -> Result<()> {
    let before = client.snapshot().await?;
    assert_eq!(
        client.command(Command::Collaborate(action.clone())).await,
        Err(Error::InvalidTransition("已插入的投递不会重复发送".into()))
    );
    let after = client.snapshot().await?;
    assert_eq!(before.collaboration, after.collaboration);
    assert_eq!(
        before.agents.values().next().unwrap().session,
        after.agents.values().next().unwrap().session
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn session_ack_requires_drained_run_and_survives_two_restarts(
        prefix in "[a-z]{8,16}"
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}
async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let gates = Rc::new(Gates::default());
    let model = Rc::new(AckModel {
        prefix: prefix.clone(),
        gates: gates.clone(),
        runs: RefCell::new(BTreeSet::new()),
        requests: Cell::new(0),
        stop: CancellationToken::new(),
    });
    let mut host = Host::default();
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(20),
        exercise(&mut host, root.path(), &model, &prefix),
    ))
    .catch_unwind()
    .await;
    gates.release_old.notify_one();
    gates.release_new.notify_one();
    gates.ids_ready.notify_one();
    model.stop.cancel();
    let closed = host.close().await;
    check_closed(closed);
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => panic!("会话确认失败：{e:?}"),
        Ok(Err(e)) => panic!("会话确认超时：{e}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
async fn exercise(
    host: &mut Host,
    root: &Path,
    model: &Rc<AckModel>,
    prefix: &str,
) -> Result<()> {
    let path = root.join("session-ack.jsonl");
    let (journal, initial) = Journal::open(&path)?;
    let client = host.start(root, model, journal, initial).await?;
    let agent = client
        .command(Command::CreateAgent {
            name: "工人".into(),
            role: "implementer".into(),
            model: "worker".into(),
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
            name: prefix.into(),
            coordinator: agent,
            members: vec![agent],
            budget: Budget {
                max_hops: 8,
                max_deliveries: 8,
            },
        }))
        .await?;
    let text = format!("{prefix}-body");
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: text.clone(),
            blocks: vec![],
            mentions: vec![Mention::Agent { agent }],
            reply_to: None,
        }))
        .await?;
    model.gates.ids.set(Some((group, message)));
    model.gates.ids_ready.notify_one();
    model.gates.old_entered.notified().await;
    let first = client.snapshot().await?;
    let original = first.collaboration.messages[0].clone();
    let old = delivery(&first).clone();
    assert!(matches!(old.state, DeliveryState::Inserted { .. }));
    let old_run = run_of(&first);
    let retry = Action::Retry {
        group,
        message,
        agent,
    };
    reject_clear(&client, agent).await?;
    reject_retry(&client, &retry).await?;
    assert_eq!(
        client
            .command(Command::StopCurrent { agent, force: true })
            .await?,
        old_run
    );
    model.gates.cancel_seen.notified().await;
    reject_clear(&client, agent).await?;
    model.gates.release_old.notify_one();
    let drained = idle(&client, 1).await?;
    assert_eq!(delivery(&drained), &old);
    assert_eq!(drained.runs[&old_run].state, RunState::Cancelled);
    assert_eq!(drained.tools.len(), 1);
    let late = &drained.tools[0];
    assert_eq!(late.run, old_run);
    assert_eq!(late.name, "group.send");
    assert!(late.output.is_none());
    assert_eq!(late.error, Some(Error::Cancelled));
    let new_session = client.command(Command::ClearSession { agent }).await?;
    let cleared = client.snapshot().await?;
    assert_ne!(new_session, old.session);
    assert_eq!(cleared.run_sessions[&old_run], old.session);
    assert_eq!(
        delivery(&cleared).state,
        DeliveryState::Blocked {
            reason: DeliveryBlock::SessionChanged,
        }
    );
    assert_eq!(
        (delivery(&cleared).input, delivery(&cleared).session),
        (old.input, old.session)
    );
    assert_eq!(
        client.command(Command::Collaborate(retry.clone())).await?,
        message
    );
    model.gates.new_entered.notified().await;
    let inserted = client.snapshot().await?;
    let new = delivery(&inserted).clone();
    assert_ne!(new.input, old.input);
    assert_eq!(new.session, new_session);
    assert!(matches!(new.state, DeliveryState::Inserted { .. }));
    let new_run = run_of(&inserted);
    assert_ne!(new_run, old_run);
    reject_retry(&client, &retry).await?;
    model.gates.release_new.notify_one();
    let settled = idle(&client, 2).await?;
    assert_eq!(
        delivery(&settled).state,
        DeliveryState::Processed { run: new_run }
    );
    assert_eq!(settled.runs[&new_run].state, RunState::Completed);
    assert_eq!(model.requests.get(), 3);
    assert_eq!(json!(settled.runs[&old_run]), json!(drained.runs[&old_run]));
    assert_eq!(
        json!(settled.sessions[&old.session]),
        json!(cleared.sessions[&old.session])
    );
    let mut record = settled.collaboration.messages[0].clone();
    record.deliveries = original.deliveries.clone();
    assert_eq!(record, original);
    assert_eq!(record.author, Principal::User);
    assert_eq!((record.id, record.root, record.hops), (message, message, 0));
    assert_eq!(record.text, text);
    assert!(record.blocks.is_empty());
    assert_eq!(settled.collaboration.origins.len(), 2);
    for d in [&old, &new] {
        let DeliveryState::Inserted { ordinal } = d.state else {
            panic!("缺少插入序号")
        };
        assert_eq!(
            settled
                .collaboration
                .origins
                .iter()
                .filter(|o| **o
                    == Origin {
                        session: d.session,
                        ordinal,
                        group,
                        message,
                    })
                .count(),
            1
        );
        let messages = &settled.sessions[&d.session].messages;
        assert_eq!(messages.iter().filter(|m| m.role == "user"
            && m.content == format!(
                "[group message={message} group={group} source=User]\n{text}"
            )).count(), 1);
        assert_eq!(
            messages[ordinal].run,
            Some(if d.session == old.session {
                old_run
            } else {
                new_run
            })
        );
    }
    assert!(
        settled.sessions[&new_session]
            .messages
            .iter()
            .all(|m| !m.content.contains(&format!("{prefix}-oldpartial")))
    );
    assert_eq!(settled.tools.len(), 2);
    assert_eq!(json!(settled.tools[0]), json!(drained.tools[0]));
    let tool = &settled.tools[1];
    assert_eq!(
        (tool.run, tool.agent, tool.name.as_str()),
        (new_run, agent, "group.send")
    );
    assert!(tool.error.is_none());
    assert!(tool.output.is_some());
    assert_eq!(
        tool.arguments,
        serde_json::to_value(Action::Acknowledge { group, message })?
    );
    drop(client);
    for _ in 0..2 {
        check_closed(host.close().await);
        let (journal, restored) = Journal::open(&path)?;
        assert_eq!(facts(&settled), facts(&restored));
        let recovered = host.start(root, model, journal, restored).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(facts(&settled), facts(&recovered.snapshot().await?));
        assert_eq!(model.requests.get(), 3);
    }
    check_closed(host.close().await);
    let mut wrong_session = settled.clone();
    wrong_session.collaboration.messages[0].deliveries[0].state =
        DeliveryState::Processed { run: old_run };
    let rejected = host
        .start(root, model, Journal::memory(), wrong_session)
        .await;
    assert!(
        matches!(rejected, Err(Error::Configuration(_))),
        "处理回执须在恢复时核对实际Run所属Session"
    );
    check_closed(host.close().await);
    Ok(())
}
