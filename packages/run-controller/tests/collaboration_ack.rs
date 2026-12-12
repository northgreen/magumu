//! 真实模型经受管群工具转发、确认处理及恢复静默。
use futures_util::FutureExt;
use magumu_run_controller::collaboration::{
    Action, Budget, DeliveryState, Mention, Origin, Principal,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

type SharedClient = Rc<RefCell<Option<Client>>>;

struct AckModel {
    name: &'static str,
    prefix: String,
    client: SharedClient,
    requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}

impl Model for AckModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.requests.borrow().is_empty();
        self.requests.borrow_mut().push(request.clone());
        let client = self.client.borrow().clone();
        let name = self.name;
        let prefix = self.prefix.clone();
        let stop = self.stop.clone();
        Box::pin(async move {
            // snapshot 在生成 Future 中调用，避免在 Actor 内等待自身。
            let work = async {
                let output = if first {
                    let client = client.ok_or_else(|| {
                        Error::Protocol("模型尚未绑定宿主 Client".into())
                    })?;
                    let snapshot = client.snapshot().await?;
                    let source = format!(
                        "{prefix}-{}",
                        if name == "a" { "root" } else { "forward" }
                    );
                    let matches: Vec<_> = snapshot
                        .collaboration
                        .messages
                        .iter()
                        .filter(|message| message.text == source)
                        .collect();
                    if matches.len() != 1 {
                        return Err(Error::Protocol(format!(
                            "模型 {name} 来源消息数量为 {}",
                            matches.len()
                        )));
                    }
                    let message = matches[0];
                    let own = snapshot
                        .agents
                        .values()
                        .find(|agent| agent.name == name)
                        .ok_or_else(|| {
                            Error::Protocol("模型自身 Agent 缺失".into())
                        })?;
                    if !message
                        .deliveries
                        .iter()
                        .any(|delivery| delivery.agent == own.id)
                    {
                        return Err(Error::Protocol(
                            "消息未投递给当前模型".into(),
                        ));
                    }
                    let inputs: Vec<_> = request
                        .messages
                        .iter()
                        .filter(|item| {
                            item.role == "user" && item.run.is_some()
                        })
                        .collect();
                    if inputs.len() != 1
                        || inputs[0]
                            .content
                            .split_once('\n')
                            .filter(|(header, _)| {
                                header.starts_with("[source session=")
                            })
                            .map_or(inputs[0].content.as_str(), |(_, body)| {
                                body
                            })
                            != format!(
                                "[group message={} group={} source={:?}]\n{}",
                                message.id,
                                message.group,
                                message.author,
                                source
                            )
                    {
                        return Err(Error::Protocol(format!(
                            "模型 {name} 实际请求来源正文错误：{inputs:?}"
                        )));
                    }
                    let mut calls = Vec::new();
                    if name == "a" {
                        let b = snapshot
                            .agents
                            .values()
                            .find(|agent| agent.name == "b")
                            .ok_or_else(|| {
                                Error::Protocol("转发接收者缺失".into())
                            })?
                            .id;
                        calls.push(tool_call(
                            "forward",
                            Action::Post {
                                group: message.group,
                                text: format!("{prefix}-forward"),
                                blocks: vec![],
                                mentions: vec![Mention::Agent { agent: b }],
                                reply_to: Some(message.id),
                            },
                        )?);
                    }
                    calls.push(tool_call(
                        "ack",
                        Action::Acknowledge {
                            group: message.group,
                            message: message.id,
                        },
                    )?);
                    calls.into_iter().map(ModelEvent::Call).collect::<Vec<_>>()
                } else {
                    vec![ModelEvent::Text(format!("{name}处理完成"))]
                };
                for event in output.into_iter().chain([ModelEvent::Finished]) {
                    events.send(event).await.map_err(|_| Error::Cancelled)?;
                }
                Ok(())
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => Err(Error::Cancelled),
                _ = cancel.cancelled() => Err(Error::Cancelled),
                result = work => result,
            }
        })
    }
}

fn tool_call(id: &str, action: Action) -> Result<ToolCall> {
    let mut arguments = serde_json::to_value(action)
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let name = if arguments["kind"] == "Post" {
        let mut body = arguments["value"].take();
        let group = body.as_object_mut().unwrap().remove("group").unwrap();
        body["target"] = serde_json::json!({
            "kind": "Group",
            "id": group
        });
        arguments = body;
        "send"
    } else {
        "group.send"
    };
    Ok(ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    })
}

#[derive(Debug)]
struct Closed {
    client: std::result::Result<(), String>,
    application: std::result::Result<(), String>,
    endpoints: usize,
}

#[derive(Default)]
struct Host {
    application: Option<Application>,
    client: Option<Client>,
    registrations: Vec<Registration>,
}

impl Host {
    async fn start(
        &mut self,
        root: &Path,
        models: &[Rc<AckModel>; 2],
        journal: Journal,
        snapshot: Snapshot,
    ) -> Result<Client> {
        let app = Application::new();
        self.application = Some(app.clone());
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let tools = Tools::in_application(app.clone());
        self.registrations = tools.builtins_with_attachments(
            AttachmentStore::new(root.join("attachments")),
        )?;
        let mut config = AgentSettings::demo();
        config.context_limit = 1_000_000;
        let registry = BTreeMap::from([
            ("a".into(), models[0].clone() as Rc<dyn Model>),
            ("b".into(), models[1].clone() as Rc<dyn Model>),
        ]);
        let client = start_in_application(
            app, config, registry, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        *models[0].client.borrow_mut() = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> Closed {
        // 第一层失败仍执行应用根回收，两层分别限时。
        let client = match self.client.take() {
            Some(client) => match tokio::time::timeout(
                Duration::from_secs(2),
                client.shutdown(),
            )
            .await
            {
                Ok(result) => result.map_err(|error| format!("{error:?}")),
                Err(error) => Err(error.to_string()),
            },
            None => Ok(()),
        };
        self.registrations.clear();
        let (application, endpoints) = match self.application.take() {
            Some(app) => {
                let result = match tokio::time::timeout(
                    Duration::from_secs(2),
                    app.shutdown(),
                )
                .await
                {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(error) => {
                        app.cancellation().cancel();
                        Err(error.to_string())
                    }
                };
                (result, app.executor().live_endpoints())
            }
            None => (Ok(()), 0),
        };
        Closed {
            client,
            application,
            endpoints,
        }
    }
}

struct Evidence {
    agents: [Id; 2],
    group: Id,
    root: Id,
    settled: Snapshot,
    restored: Snapshot,
    recovered: Snapshot,
    counts: [usize; 2],
    after_counts: [usize; 2],
    first_close: Closed,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn actual_forward_and_ack_survive_restart(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}

async fn scenario(prefix: String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ack.jsonl");
    let stop = CancellationToken::new();
    let shared = Rc::new(RefCell::new(None));
    let models = ["a", "b"].map(|name| {
        Rc::new(AckModel {
            name,
            prefix: prefix.clone(),
            client: shared.clone(),
            requests: RefCell::new(vec![]),
            stop: stop.clone(),
        })
    });
    let mut host = Host::default();
    let result = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(16),
        exercise(&mut host, directory.path(), &models, &prefix),
    ))
    .catch_unwind()
    .await;
    if !matches!(&result, Ok(Ok(Ok(_))))
        && let Some(client) = host.client.as_ref()
        && let Ok(Ok(snapshot)) =
            tokio::time::timeout(Duration::from_secs(1), client.snapshot())
                .await
    {
        eprintln!(
            "转发现场 groups={:?}; runs={:?}; tools={:?}",
            snapshot.collaboration,
            snapshot
                .runs
                .iter()
                .map(|(id, run)| { (id, run.agent, &run.state, &run.error) })
                .collect::<Vec<_>>(),
            snapshot.tools
        );
    }
    stop.cancel();
    shared.borrow_mut().take();
    let final_close = host.close().await;
    check_closed(&final_close);
    let evidence = match result {
        Ok(Ok(Ok(evidence))) => evidence,
        Ok(Ok(Err(error))) => panic!("转发确认失败：{error:?}"),
        Ok(Err(error)) => panic!("转发确认超时：{error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    };
    check_closed(&evidence.first_close);
    check_evidence(&evidence, &models, &prefix);
    let (journal, reopened) = Journal::open(&path).unwrap();
    check_persisted(&evidence.settled, &reopened);
    drop(journal);
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    models: &[Rc<AckModel>; 2],
    prefix: &str,
) -> Result<Evidence> {
    let path = root.join("ack.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, models, journal, snapshot).await?;
    let mut agents = [0; 2];
    for (index, name) in ["a", "b"].into_iter().enumerate() {
        agents[index] = client
            .command(Command::CreateAgent {
                name: name.into(),
                role: "implementer".into(),
                model: name.into(),
                workspace: root.into(),
            })
            .await?;
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(agents[index]),
                enabled: true,
            })
            .await?;
    }
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: prefix.into(),
            coordinator: agents[0],
            members: agents.to_vec(),
            budget: Budget::default(),
        }))
        .await?;
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-root"),
            blocks: vec![],
            mentions: vec![Mention::Agent { agent: agents[0] }],
            reply_to: None,
        }))
        .await?;
    let settled = processed(&client).await?;
    let counts = request_counts(models);
    models[0].client.borrow_mut().take();
    let first_close = host.close().await;
    drop(client);
    let (journal, restored) = Journal::open(&path)?;
    let recovered_client =
        host.start(root, models, journal, restored.clone()).await?;
    recovered_client.snapshot().await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recovered = recovered_client.snapshot().await?;
    let after_counts = request_counts(models);
    Ok(Evidence {
        agents,
        group,
        root: message,
        settled,
        restored,
        recovered,
        counts,
        after_counts,
        first_close,
    })
}

async fn processed(client: &Client) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if snapshot.collaboration.messages.len() == 2
            && snapshot.collaboration.messages.iter().all(|message| {
                message.deliveries.len() == 1
                    && matches!(
                        message.deliveries[0].state,
                        DeliveryState::Processed { .. }
                    )
            })
            && snapshot
                .agents
                .values()
                .all(|agent| agent.current.is_none() && agent.queue.is_empty())
            && snapshot.turns.len() == 2
            && snapshot
                .turns
                .values()
                .all(|turn| turn.execution.state.terminal())
        {
            return Ok(snapshot);
        }
        match events.recv().await {
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                return Err(Error::Interrupted);
            }
        }
    }
}

fn request_counts(models: &[Rc<AckModel>; 2]) -> [usize; 2] {
    models.each_ref().map(|model| model.requests.borrow().len())
}

fn check_closed(closed: &Closed) {
    assert!(closed.client.is_ok(), "{closed:?}");
    assert!(closed.application.is_ok(), "{closed:?}");
    assert_eq!(closed.endpoints, 0, "{closed:?}");
}

fn check_evidence(e: &Evidence, models: &[Rc<AckModel>; 2], prefix: &str) {
    let snapshot = &e.settled;
    assert!(snapshot.tasks.is_empty());
    assert_eq!(snapshot.collaboration.groups.len(), 1);
    assert_eq!(snapshot.collaboration.messages.len(), 2);
    assert_eq!(snapshot.collaboration.origins.len(), 2);
    assert_ne!(
        snapshot.agents[&e.agents[0]].session,
        snapshot.agents[&e.agents[1]].session
    );
    let root = snapshot
        .collaboration
        .messages
        .iter()
        .find(|message| message.id == e.root)
        .unwrap();
    let forward = snapshot
        .collaboration
        .messages
        .iter()
        .find(|message| message.text == format!("{prefix}-forward"))
        .unwrap();
    assert_eq!(root.author, Principal::User);
    assert_eq!(root.text, format!("{prefix}-root"));
    assert_eq!((root.root, root.hops, root.reply_to), (root.id, 0, None));
    assert_eq!(
        (forward.root, forward.hops, forward.reply_to),
        (root.id, 1, Some(root.id))
    );
    let Principal::Agent { agent, run } = forward.author else {
        panic!("转发来源须为真实 Agent")
    };
    assert_eq!(agent, e.agents[0]);
    assert_eq!(snapshot.runs[&run].agent, agent);
    assert_eq!(snapshot.runs[&run].state, RunState::Completed);
    assert_eq!(snapshot.tools.len(), 3);
    for tool in &snapshot.tools {
        assert!(matches!(tool.name.as_str(), "send" | "group.send"));
        assert!(tool.error.is_none(), "{tool:?}");
        assert!(tool.output.is_some(), "{tool:?}");
        assert!(tool.finished_ms.is_some(), "{tool:?}");
        assert_eq!(snapshot.runs[&tool.run].agent, tool.agent);
    }
    let actions: Vec<Action> = snapshot
        .tools
        .iter()
        .map(|tool| {
            let mut arguments = tool.arguments.clone();
            if tool.name == "send" {
                assert_eq!(arguments["target"]["kind"], "Group");
                let target = arguments
                    .as_object_mut()
                    .unwrap()
                    .remove("target")
                    .unwrap();
                arguments["group"] = target["id"].clone();
                arguments = serde_json::json!({
                    "kind": "Post",
                    "value": arguments
                });
            }
            let action = serde_json::from_value(arguments).unwrap();
            if tool.name == "send" {
                assert!(matches!(action, Action::Post { .. }));
            } else {
                assert!(matches!(
                    action,
                    Action::Route { .. } | Action::Acknowledge { .. }
                ));
            }
            action
        })
        .collect();
    assert_eq!(
        actions
            .iter()
            .filter(|action| matches!(action, Action::Post { .. }))
            .count(),
        1
    );
    for (message, agent) in [(root, e.agents[0]), (forward, e.agents[1])] {
        assert_eq!(message.group, e.group);
        assert!(message.blocks.is_empty());
        assert_eq!(message.deliveries.len(), 1);
        let delivery = &message.deliveries[0];
        assert_eq!(delivery.agent, agent);
        assert_eq!(delivery.session, snapshot.agents[&agent].session);
        let DeliveryState::Processed { run } = delivery.state else {
            panic!("缺少处理回执")
        };
        let turn = &snapshot.turns[&delivery.input];
        assert_eq!(turn.session, delivery.session);
        assert_eq!(turn.execution.assigned, Some(agent));
        assert_eq!(turn.execution.state, TaskState::Completed);
        assert_eq!(turn.execution.attempts, vec![run]);
        assert_eq!(snapshot.runs[&run].agent, agent);
        assert_eq!(
            snapshot.runs[&run].subject,
            ExecutionSubject::ConversationTurn(delivery.input)
        );
        assert_eq!(snapshot.runs[&run].state, RunState::Completed);
        let session = &snapshot.sessions[&delivery.session];
        let matching: Vec<_> = session
            .messages
            .iter()
            .enumerate()
            .filter(|(_, raw)| {
                raw.role == "user"
                    && raw.content.split_once('\n').map(|(_, body)| body)
                        == Some(message.text.as_str())
            })
            .collect();
        assert_eq!(matching.len(), 1);
        let (ordinal, raw) = matching[0];
        assert_eq!(raw.run, Some(run));
        assert!(snapshot.collaboration.origins.contains(&Origin {
            session: delivery.session,
            ordinal,
            group: e.group,
            message: message.id
        }));
        assert_eq!(
            actions
                .iter()
                .filter(|action| **action
                    == Action::Acknowledge {
                        group: e.group,
                        message: message.id
                    })
                .count(),
            1
        );
    }
    assert_eq!(
        forward.author,
        Principal::Agent {
            agent: e.agents[0],
            run: snapshot.turns[&root.deliveries[0].input].execution.attempts
                [0]
        }
    );
    assert!(
        e.counts.iter().all(|count| *count >= 2),
        "缺少工具结果续写：{:?}",
        e.counts
    );
    assert!(
        e.counts.iter().sum::<usize>() <= 6,
        "请求循环异常：{:?}",
        e.counts
    );
    assert_eq!(e.after_counts, e.counts);
    assert_eq!(request_counts(models), e.counts);
    for model in models {
        assert!(model.client.borrow().is_none());
    }
    check_persisted(snapshot, &e.restored);
    check_persisted(snapshot, &e.recovered);
    assert!(
        e.recovered
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty())
    );
}

fn check_persisted(before: &Snapshot, after: &Snapshot) {
    assert!(after.tasks.is_empty());
    assert_eq!(before.collaboration, after.collaboration);
    assert_eq!(before.tools, after.tools);
    assert_eq!(before.sessions.len(), after.sessions.len());
    for (id, session) in &before.sessions {
        assert_eq!(
            serde_json::to_value(&session.messages).unwrap(),
            serde_json::to_value(&after.sessions[id].messages).unwrap()
        );
    }
}
