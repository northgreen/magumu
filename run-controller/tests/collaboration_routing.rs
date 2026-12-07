//! 原消息路由的真实工具、人工补位、修订、预算及恢复验证。
use futures_util::FutureExt;
use magumu_collaboration::CollaborationStateExt;
use magumu_run_controller::collaboration::{
    Action, Budget, DeliveryBlock, DeliveryState, Failure, Member, Mention,
    Origin, Principal,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use serde_json::json;
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type SharedClient = Rc<RefCell<Option<Client>>>;
struct RouteModel {
    name: &'static str,
    client: SharedClient,
    requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}
impl Model for RouteModel {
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
        let stop = self.stop.clone();
        Box::pin(async move {
            let work = async {
                let mut output = vec![];
                if first {
                    // 真实观察在既有模型 Future 中，Actor 已释放执行权。
                    let snapshot =
                        client.expect("模型 Client").snapshot().await?;
                    assert_eq!(snapshot.collaboration.messages.len(), 1);
                    let message = &snapshot.collaboration.messages[0];
                    let group = snapshot.collaboration.group(message.group)?;
                    let agent = snapshot
                        .agents
                        .values()
                        .find(|a| a.name == name)
                        .unwrap()
                        .id;
                    let target = snapshot
                        .agents
                        .values()
                        .find(|a| a.name == if name == "a" { "b" } else { "a" })
                        .unwrap()
                        .id;
                    let header = format!(
                        "[group message={} group={} source=User]",
                        message.id, group.id,
                    );
                    let inputs: Vec<_> = request
                        .messages
                        .iter()
                        .filter(|m| {
                            m.role == "user"
                                && m.run.is_some()
                                && m.content.lines().any(|line| line == header)
                        })
                        .collect();
                    assert_eq!(inputs.len(), 1);
                    let raw = inputs[0];
                    let body = raw
                        .content
                        .split_once('\n')
                        .filter(|(h, _)| h.starts_with("[source session="))
                        .map_or(raw.content.as_str(), |(_, body)| body);
                    assert_eq!(body, format!("{header}\n{}", message.text));
                    let run = raw.run.unwrap();
                    assert_eq!(snapshot.runs[&run].agent, agent);
                    let delivery = message
                        .deliveries
                        .iter()
                        .find(|d| d.agent == agent)
                        .unwrap();
                    assert_eq!(
                        snapshot.runs[&run].subject,
                        ExecutionSubject::ConversationTurn(delivery.input)
                    );
                    assert!(snapshot.collaboration.origins.iter().any(|o| {
                        o.message == message.id
                            && o.session == delivery.session
                            && snapshot.sessions[&o.session].messages[o.ordinal]
                                .run
                                == Some(run)
                    }));
                    let action = route(
                        group.id,
                        message.id,
                        group.revision,
                        if name == "a" { 0 } else { 1 },
                        target,
                    );
                    let count = if name == "a" { 2 } else { 1 };
                    for index in 0..count {
                        output.push(ModelEvent::Call(call(
                            format!("{name}-route-{index}"),
                            action.clone(),
                        )));
                    }
                    output.push(ModelEvent::Call(call(
                        format!("{name}-ack"),
                        Action::Acknowledge {
                            group: group.id,
                            message: message.id,
                        },
                    )));
                } else {
                    output.push(ModelEvent::Text(format!("{name}处理完成")));
                }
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
fn call(id: String, action: Action) -> ToolCall {
    ToolCall {
        id,
        name: "group.send".into(),
        arguments: serde_json::to_value(action).unwrap(),
    }
}
fn route(
    group: Id,
    message: Id,
    revision: u64,
    routing_revision: u64,
    agent: Id,
) -> Action {
    Action::Route {
        group,
        message,
        revision,
        routing_revision,
        mentions: vec![Mention::Agent { agent }; 2],
    }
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
        models: &[Rc<RouteModel>; 2],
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
        // 路由消息断言独立于临时盘的余量提醒，生产默认保持原样。
        config.resources.filesystem_floor_bytes =
            std::num::NonZeroU64::new(1).unwrap();
        let registry = BTreeMap::from([
            ("coordinator".into(), models[0].clone() as Rc<dyn Model>),
            ("worker".into(), models[1].clone() as Rc<dyn Model>),
        ]);
        let client = start_in_application(
            app, config, registry, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        *models[0].client.borrow_mut() = Some(client.clone());
        Ok(client)
    }
    async fn close(&mut self) {
        // 两层分别关闭；第一层失败仍执行应用根回收。
        let client = if let Some(client) = self.client.take() {
            tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
        } else {
            Ok(())
        };
        self.registrations.clear();
        let application = if let Some(app) = self.application.take() {
            let result =
                tokio::time::timeout(Duration::from_secs(2), app.shutdown())
                    .await;
            if result.is_err() {
                app.cancellation().cancel();
            }
            let result = result
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()));
            assert_eq!(app.executor().live_endpoints(), 0);
            result
        } else {
            Ok(())
        };
        assert!(client.is_ok(), "{client:?}");
        assert!(application.is_ok(), "{application:?}");
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn real_routing_and_manual_recovery(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            for offline in [false, true] { scenario(&prefix, offline).await; }
        }));
    }
}
async fn scenario(prefix: &str, offline: bool) {
    let root = tempfile::tempdir().unwrap();
    let shared = Rc::new(RefCell::new(None));
    let stop = CancellationToken::new();
    let models = ["a", "b"].map(|name| {
        Rc::new(RouteModel {
            name,
            client: shared.clone(),
            requests: RefCell::new(vec![]),
            stop: stop.clone(),
        })
    });
    let mut host = Host::default();
    let result = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(56),
        exercise(&mut host, root.path(), &models, prefix, offline),
    ))
    .catch_unwind()
    .await;
    stop.cancel();
    shared.borrow_mut().take();
    host.close().await;
    match result {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => panic!("路由失败：{e:?}"),
        Ok(Err(e)) => panic!("路由超时：{e}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}
async fn processed(client: &Client, offline: bool) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let s = client.snapshot().await?;
        if s.collaboration.messages.len() == 1
            && s.collaboration.messages[0].deliveries.len() == 2
            && s.collaboration.messages[0]
                .deliveries
                .iter()
                .filter(|d| matches!(d.state, DeliveryState::Processed { .. }))
                .count()
                == if offline { 1 } else { 2 }
            && s.agents
                .values()
                .all(|a| a.current.is_none() && a.queue.is_empty())
            && s.turns.values().all(|t| t.execution.state.terminal())
        {
            return Ok(s);
        }
        match events.recv().await {
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(_) => return Err(Error::Interrupted),
        }
    }
}
fn facts(s: &Snapshot) -> serde_json::Value {
    json!([
        s.collaboration,
        s.sessions,
        s.runs,
        s.turns,
        s.tools,
        s.tasks
    ])
}
fn read_checkpoint(path: &Path) -> Snapshot {
    // 按 journal.rs 的完整行提交协议读取首条路由检查点。
    let bytes = std::fs::read(path).unwrap();
    let end = bytes.iter().rposition(|b| *b == b'\n').unwrap();
    bytes[..=end]
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|line| serde_json::from_slice::<Snapshot>(line).unwrap())
        .find(|s| !s.collaboration.routes.is_empty())
        .unwrap()
}
async fn exercise(
    host: &mut Host,
    root: &Path,
    models: &[Rc<RouteModel>; 2],
    prefix: &str,
    offline: bool,
) -> Result<()> {
    let path = root.join("routing.jsonl");
    let (journal, initial) = Journal::open(&path)?;
    let client = host.start(root, models, journal, initial).await?;
    let mut agents = [0; 3];
    for (index, name) in ["a", "b", "c"].into_iter().enumerate() {
        agents[index] = client
            .command(Command::CreateAgent {
                name: name.into(),
                role: if index == 0 {
                    "reviewer"
                } else {
                    "implementer"
                }
                .into(),
                model: if index == 0 { "coordinator" } else { "worker" }.into(),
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
    let [a, b, c] = agents;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: prefix.into(),
            coordinator: a,
            members: agents.to_vec(),
            budget: Budget {
                max_hops: 8,
                max_deliveries: 2,
            },
        }))
        .await?;
    let s = client.snapshot().await?;
    client
        .command(Command::Collaborate(Action::UpsertMember {
            group,
            revision: s.collaboration.group(group)?.revision,
            member: Member {
                agent: b,
                manager: true,
                explicit: true,
                automatic: false,
                interests: vec![],
            },
        }))
        .await?;
    if offline {
        client
            .command(Command::SetAgentEnabled {
                agent: a,
                enabled: false,
            })
            .await?;
    }
    let revision = client
        .snapshot()
        .await?
        .collaboration
        .group(group)?
        .revision;
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-root"),
            blocks: vec![],
            mentions: vec![],
            reply_to: None,
        }))
        .await?;
    if offline {
        let blocked = client.snapshot().await?;
        assert_eq!(blocked.collaboration.messages[0].deliveries.len(), 1);
        assert_eq!(blocked.collaboration.messages[0].deliveries[0].agent, a);
        assert_eq!(
            blocked.collaboration.messages[0].deliveries[0].state,
            DeliveryState::Blocked {
                reason: DeliveryBlock::Disabled
            }
        );
        assert!(models[0].requests.borrow().is_empty());
        let action = route(group, message, revision, 0, b);
        client.command(Command::Collaborate(action.clone())).await?;
        client.command(Command::Collaborate(action)).await?;
    }
    let settled = processed(&client, offline).await?;
    check(&settled, models, agents, prefix, offline, revision);
    let stable = settled.collaboration.messages[0].deliveries.clone();
    let mut member = settled
        .collaboration
        .group(group)?
        .members
        .iter()
        .find(|m| m.agent == b)
        .unwrap()
        .clone();
    member.interests = vec![format!("{prefix}-changed")];
    client
        .command(Command::Collaborate(Action::UpsertMember {
            group,
            revision,
            member,
        }))
        .await?;
    let changed = client.snapshot().await?;
    let current = changed.collaboration.group(group)?.revision;
    assert!(current > revision);
    for (gr, mr, failure) in [
        (
            revision,
            1,
            Failure::Conflict {
                expected: revision,
                actual: current,
            },
        ),
        (
            current,
            0,
            Failure::Conflict {
                expected: 0,
                actual: 1,
            },
        ),
        (current, 1, Failure::BudgetExceeded { root: message }),
    ] {
        assert_eq!(
            client
                .command(Command::Collaborate(route(group, message, gr, mr, c)))
                .await,
            Err(Error::Collaboration(failure))
        );
        assert_eq!(facts(&changed), facts(&client.snapshot().await?));
    }
    let counts = models.each_ref().map(|m| m.requests.borrow().len());
    models[0].client.borrow_mut().take();
    host.close().await;
    drop(client);
    let checkpoint = read_checkpoint(&path);
    assert_eq!(
        checkpoint.collaboration.routes,
        settled.collaboration.routes
    );
    let delivery = checkpoint.collaboration.messages[0]
        .deliveries
        .iter()
        .find(|d| d.agent == b)
        .unwrap();
    assert_eq!(delivery.input, stable[1].input);
    assert_eq!(delivery.session, stable[1].session);
    assert_eq!(checkpoint.collaboration.messages[0].deliveries.len(), 2);
    assert!(
        checkpoint.turns.contains_key(&delivery.input)
            || checkpoint
                .interjections
                .iter()
                .any(|i| i.id == delivery.input)
    );
    let (journal, reopened) = Journal::open(&path)?;
    assert_eq!(facts(&changed), facts(&reopened));
    let client = host.start(root, models, journal, reopened).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recovered = client.snapshot().await?;
    assert_eq!(facts(&changed), facts(&recovered));
    assert_eq!(recovered.collaboration.messages[0].deliveries, stable);
    assert_eq!(models.each_ref().map(|m| m.requests.borrow().len()), counts);
    if !offline {
        reject_other_message_run(host, root, models, &client, group, prefix)
            .await?;
    }
    Ok(())
}

/// 使用同一协调者的另一条真实消息Run，验证恢复仍要求原消息来源。
async fn reject_other_message_run(
    host: &mut Host,
    root: &Path,
    models: &[Rc<RouteModel>; 2],
    client: &Client,
    group: Id,
    prefix: &str,
) -> Result<()> {
    let coordinator = client
        .snapshot()
        .await?
        .collaboration
        .group(group)?
        .coordinator;
    let mut events = client.subscribe();
    let second = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: format!("{prefix}-other-source"),
            blocks: vec![],
            mentions: vec![Mention::Agent { agent: coordinator }],
            reply_to: None,
        }))
        .await?;
    let mut snapshot = loop {
        let snapshot = client.snapshot().await?;
        let ready = snapshot.collaboration.origins.iter().any(|origin| {
            origin.message == second
                && snapshot.sessions[&origin.session].messages[origin.ordinal]
                    .run
                    .is_some_and(|run| {
                        snapshot.runs[&run].state == RunState::Completed
                    })
        });
        if ready
            && snapshot
                .agents
                .values()
                .all(|agent| agent.current.is_none() && agent.queue.is_empty())
        {
            break snapshot;
        }
        match events.recv().await {
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(error) => return Err(Error::Protocol(error.to_string())),
        }
    };
    let origin = snapshot
        .collaboration
        .origins
        .iter()
        .find(|origin| origin.message == second)
        .unwrap();
    let run = snapshot.sessions[&origin.session].messages[origin.ordinal]
        .run
        .unwrap();
    assert_eq!(snapshot.runs[&run].agent, coordinator);
    assert_ne!(
        snapshot.collaboration.routes[0].source,
        Principal::Agent {
            agent: coordinator,
            run
        }
    );
    snapshot.collaboration.routes[0].source = Principal::Agent {
        agent: coordinator,
        run,
    };
    host.close().await;
    models[0].client.borrow_mut().take();
    let rejected = host.start(root, models, Journal::memory(), snapshot).await;
    assert!(
        matches!(rejected, Err(Error::Configuration(_))),
        "同Agent的异消息Run须在恢复入口拒绝"
    );
    host.close().await;
    Ok(())
}
fn check(
    s: &Snapshot,
    models: &[Rc<RouteModel>; 2],
    agents: [Id; 3],
    prefix: &str,
    offline: bool,
    revision: u64,
) {
    let [a, b, c] = agents;
    assert!(s.tasks.is_empty());
    assert_eq!(s.collaboration.messages.len(), 1);
    let m = &s.collaboration.messages[0];
    assert_eq!(m.author, Principal::User);
    assert_eq!(m.text, format!("{prefix}-root"));
    assert_eq!((m.root, m.hops, m.reply_to), (m.id, 0, None));
    assert!(m.blocks.is_empty());
    assert_eq!(m.deliveries.len(), 2);
    assert_eq!(
        m.deliveries.iter().map(|d| d.agent).collect::<Vec<_>>(),
        vec![a, b]
    );
    assert_ne!(m.deliveries[0].input, m.deliveries[1].input);
    assert_ne!(s.agents[&a].session, s.agents[&b].session);
    assert!(s.sessions[&s.agents[&c].session].messages.is_empty());
    assert!(!s.runs.values().any(|r| r.agent == c));
    assert_eq!(s.collaboration.routes.len(), 1);
    let r = &s.collaboration.routes[0];
    assert_eq!(
        (r.group, r.message, r.revision, r.routing_revision),
        (m.group, m.id, revision, 0)
    );
    assert_eq!(r.recipients, vec![b]);
    assert!(r.created_ms >= m.created_ms);
    if offline {
        assert_eq!(r.source, Principal::User);
    } else {
        let DeliveryState::Processed { run } = m.deliveries[0].state else {
            panic!("协调者缺少处理回执")
        };
        assert_eq!(r.source, Principal::Agent { agent: a, run });
        assert_eq!(s.runs[&run].agent, a);
    }
    let expected = if offline { 1 } else { 2 };
    assert_eq!(s.collaboration.origins.len(), expected);
    assert_eq!(s.turns.len(), expected);
    assert_eq!(s.runs.len(), expected);
    for d in &m.deliveries {
        if offline && d.agent == a {
            assert_eq!(
                d.state,
                DeliveryState::Blocked {
                    reason: DeliveryBlock::Disabled
                }
            );
            continue;
        }
        let DeliveryState::Processed { run } = d.state else {
            panic!("接收者缺少处理回执")
        };
        let turn = &s.turns[&d.input];
        assert_eq!(turn.execution.attempts, vec![run]);
        assert_eq!(turn.execution.state, TaskState::Completed);
        assert_eq!(turn.execution.assigned, Some(d.agent));
        assert_eq!(turn.session, d.session);
        assert_eq!(s.runs[&run].agent, d.agent);
        assert_eq!(s.runs[&run].state, RunState::Completed);
        assert_eq!(
            s.runs[&run].subject,
            ExecutionSubject::ConversationTurn(d.input)
        );
        let session = &s.sessions[&d.session];
        let raw: Vec<_> = session
            .messages
            .iter()
            .enumerate()
            .filter(|(_, raw)| raw.role == "user" && raw.run == Some(run))
            .collect();
        assert_eq!(raw.len(), 1);
        assert_eq!(
            raw[0].1.content,
            format!(
                "[group message={} group={} source=User]\n{}",
                m.id, m.group, m.text
            )
        );
        assert!(s.collaboration.origins.contains(&Origin {
            session: d.session,
            ordinal: raw[0].0,
            group: m.group,
            message: m.id,
        }));
    }
    assert_eq!(s.tools.len(), if offline { 2 } else { 5 });
    for tool in &s.tools {
        assert_eq!(tool.name, "group.send");
        assert_eq!(s.runs[&tool.run].agent, tool.agent);
        assert!(tool.finished_ms.is_some());
        if tool.id == "b-route-0" {
            assert_eq!(
                tool.error,
                Some(Error::Collaboration(Failure::PermissionDenied {
                    group: m.group
                }))
            );
        } else {
            assert!(tool.error.is_none(), "{tool:?}");
        }
        if tool.id == "a-route-0" {
            let output = tool.output.as_ref().unwrap();
            assert_eq!(output["added"].as_array().unwrap().len(), 1);
            assert_eq!(
                output["added"][0]["input"],
                json!(m.deliveries[1].input)
            );
        }
        if tool.id == "a-route-1" {
            assert_eq!(tool.output.as_ref().unwrap()["added"], json!([]));
        }
    }
    assert_eq!(
        models[0].requests.borrow().len(),
        if offline { 0 } else { 2 }
    );
    assert_eq!(models[1].requests.borrow().len(), 2);
}
