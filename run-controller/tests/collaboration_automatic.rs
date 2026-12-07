use futures_util::FutureExt;
use magumu_collaboration::CollaborationStateExt;
use magumu_run_controller::collaboration::{
    Action, AutomaticRule, AutomaticSource, Budget, DeliveryState, Failure,
    Group, Member, Origin, Principal,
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
    call: Rc<RefCell<Option<ToolCall>>>,
    requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}

impl Model for LocalModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request);
        let response = self
            .call
            .borrow_mut()
            .take()
            .map(ModelEvent::Call)
            .unwrap_or_else(|| ModelEvent::Text("automatic complete".into()));
        let stop = self.stop.clone();
        Box::pin(async move {
            for event in [response, ModelEvent::Finished] {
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
    application: Option<Application>,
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
        let models = BTreeMap::from([("local".into(), model as Rc<dyn Model>)]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(
        &mut self,
    ) -> (Result<()>, std::result::Result<(), String>, usize) {
        let client = match self.client.take() {
            Some(client) => {
                tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                    .await
                    .map_err(|e| Error::Protocol(e.to_string()))
                    .and_then(|r| r)
            }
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
                    Ok(result) => result.map_err(|e| e.to_string()),
                    Err(error) => {
                        app.cancellation().cancel();
                        Err(error.to_string())
                    }
                };
                (result, app.executor().live_endpoints())
            }
            None => (Ok(()), 0),
        };
        (client, application, endpoints)
    }
}

fn closed(result: (Result<()>, std::result::Result<(), String>, usize)) {
    assert!(result.0.is_ok(), "{:?}", result.0);
    assert!(result.1.is_ok(), "{:?}", result.1);
    assert_eq!(result.2, 0);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2))]
    #[test]
    fn automatic_roles_delivery_permission_and_recovery(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}

async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let model = Rc::new(LocalModel {
        call: Rc::new(RefCell::new(None)),
        requests: RefCell::new(Vec::new()),
        stop: CancellationToken::new(),
    });
    let mut host = Host::default();
    // 每例工作56秒，异常后的两级关闭各预留2秒。
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(56),
        exercise(&mut host, root.path(), &model, &prefix),
    ))
    .catch_unwind()
    .await;
    model.stop.cancel();
    closed(host.close().await);
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => panic!("automatic scenario failed: {error:?}"),
        Ok(Err(error)) => panic!("automatic scenario timed out: {error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

async fn create(
    client: &Client,
    root: &Path,
    name: String,
    role: &str,
) -> Result<Id> {
    client
        .command(Command::CreateAgent {
            name,
            role: role.into(),
            model: "local".into(),
            workspace: root.into(),
        })
        .await
}

fn group(snapshot: &Snapshot, id: Id) -> &Group {
    snapshot.collaboration.group(id).unwrap()
}

fn role_source(agent: Id) -> AutomaticSource {
    AutomaticSource::Role {
        agent,
        role: "implementer".into(),
    }
}

fn member(group: &Group, agent: Id) -> &Member {
    group.members.iter().find(|m| m.agent == agent).unwrap()
}

fn excluded(group: &Group, agent: Id) {
    assert!(group.automatic_exclusions.contains(&agent));
    assert!(
        !group
            .members
            .iter()
            .any(|m| m.agent == agent && m.effective())
    );
    assert!(!group.automatic_sources.iter().any(|s| match s {
        AutomaticSource::Managed { agent: id }
        | AutomaticSource::Role { agent: id, .. } => *id == agent,
    }));
}

async fn rules(
    client: &Client,
    id: Id,
    rules: Vec<AutomaticRule>,
) -> Result<()> {
    let snapshot = client.snapshot().await?;
    client
        .command(Command::Collaborate(Action::SetAutomaticRoles {
            group: id,
            revision: group(&snapshot, id).revision,
            rules,
        }))
        .await?;
    Ok(())
}

async fn remove(client: &Client, id: Id, agent: Id) -> Result<()> {
    let snapshot = client.snapshot().await?;
    client
        .command(Command::Collaborate(Action::RemoveMember {
            group: id,
            revision: group(&snapshot, id).revision,
            agent,
        }))
        .await?;
    Ok(())
}

async fn idle(client: &Client) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if snapshot.turns.len() == 1
            && snapshot
                .turns
                .values()
                .all(|t| t.execution.state.terminal())
            && snapshot
                .agents
                .values()
                .all(|a| a.current.is_none() && a.queue.is_empty())
        {
            return Ok(snapshot);
        }
        match events.recv().await {
            Ok(_)
            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(_) => return Err(Error::Interrupted),
        }
    }
}

fn persisted(before: &Snapshot, after: &Snapshot) {
    for (left, right) in [
        (json!(before.collaboration), json!(after.collaboration)),
        (json!(before.sessions), json!(after.sessions)),
        (json!(before.runs), json!(after.runs)),
        (json!(before.tools), json!(after.tools)),
        (json!(before.turns), json!(after.turns)),
    ] {
        assert_eq!(
            serde_json::to_vec(&left).unwrap(),
            serde_json::to_vec(&right).unwrap()
        );
    }
}

fn unchanged(mut before: Snapshot, mut after: Snapshot) {
    // 组件观测状态与领域事实独立；sequence仍参与逐字比较。
    before.components.clear();
    after.components.clear();
    assert_eq!(
        serde_json::to_vec(&before).unwrap(),
        serde_json::to_vec(&after).unwrap()
    );
}

fn first_worker_checkpoint(path: &Path, worker: Id) -> Snapshot {
    let bytes = std::fs::read(path).unwrap();
    let end = bytes.iter().rposition(|b| *b == b'\n').unwrap();
    // journal.rs当前逐行写入Snapshot，且仅完整行属于已提交记录。
    bytes[..=end]
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|line| serde_json::from_slice::<Snapshot>(line).unwrap())
        .find(|snapshot| snapshot.agents.contains_key(&worker))
        .expect("worker creation must reach the real journal")
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    model: &Rc<LocalModel>,
    prefix: &str,
) -> Result<()> {
    let path = root.join("automatic.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, model.clone(), journal, snapshot).await?;
    let coordinator =
        create(&client, root, format!("{prefix}-coordinator"), "reviewer")
            .await?;
    let id = client
        .command(Command::Collaborate(Action::Create {
            name: prefix.into(),
            coordinator,
            members: vec![],
            budget: Budget::default(),
        }))
        .await?;
    let topic = format!("{prefix}-topic");
    let automatic = vec![AutomaticRule {
        role: "implementer".into(),
        interests: vec![topic.clone()],
    }];
    rules(&client, id, automatic.clone()).await?;
    let initial = client.snapshot().await?;
    let current = group(&initial, id);
    assert_eq!(current.members.len(), 1);
    assert_eq!(current.members[0].agent, coordinator);
    assert!(current.members[0].manager && current.members[0].effective());
    assert!(current.automatic_sources.is_empty());
    assert!(current.automatic_exclusions.is_empty());
    assert_eq!(current.automatic_rules, automatic);
    let worker =
        create(&client, root, format!("{prefix}-worker"), "implementer")
            .await?;
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Agent(worker),
            enabled: true,
        })
        .await?;
    let created = client.snapshot().await?;
    let earliest = first_worker_checkpoint(&path, worker);
    for snapshot in [&created, &earliest] {
        let current = group(snapshot, id);
        assert_eq!(
            member(current, worker),
            &Member {
                agent: worker,
                explicit: false,
                automatic: true,
                manager: false,
                interests: vec![],
            }
        );
        assert_eq!(current.automatic_sources, vec![role_source(worker)]);
        assert_eq!(current.automatic_rules, automatic);
        assert_ne!(
            snapshot.agents[&worker].session,
            snapshot.agents[&coordinator].session
        );
        assert!(
            snapshot.sessions[&snapshot.agents[&worker].session]
                .messages
                .is_empty()
        );
        assert!(snapshot.runs.is_empty());
        assert!(snapshot.turns.is_empty());
    }
    assert!(model.requests.borrow().is_empty());
    *model.call.borrow_mut() = Some(ToolCall {
        id: format!("{prefix}-pause"),
        name: "group.manage".into(),
        arguments: serde_json::to_value(Action::Pause {
            group: id,
            revision: group(&created, id).revision,
            paused: true,
        })
        .unwrap(),
    });
    let message = client
        .command(Command::Collaborate(Action::Post {
            group: id,
            text: topic.clone(),
            blocks: vec![],
            mentions: vec![
                magumu_run_controller::collaboration::Mention::Agent {
                    agent: worker,
                },
            ],
            reply_to: None,
        }))
        .await?;
    let delivered = idle(&client).await?;
    check_delivery(
        &delivered,
        model,
        id,
        coordinator,
        worker,
        message,
        &topic,
        prefix,
    );

    remove(&client, id, worker).await?;
    let removed = client.snapshot().await?;
    excluded(group(&removed, id), worker);
    let third =
        create(&client, root, format!("{prefix}-third"), "implementer").await?;
    let joined = client.snapshot().await?;
    excluded(group(&joined, id), worker);
    assert!(member(group(&joined, id), third).automatic);
    assert!(!member(group(&joined, id), third).manager);
    assert!(
        group(&joined, id)
            .automatic_sources
            .contains(&role_source(third))
    );
    assert_ne!(
        joined.agents[&third].session,
        joined.agents[&worker].session
    );
    client
        .command(Command::Collaborate(Action::UpsertMember {
            group: id,
            revision: group(&joined, id).revision,
            member: Member {
                agent: worker,
                explicit: true,
                automatic: false,
                manager: false,
                interests: vec![],
            },
        }))
        .await?;
    let upserted = client.snapshot().await?;
    let current = group(&upserted, id);
    assert!(!current.automatic_exclusions.contains(&worker));
    assert!(
        member(current, worker).explicit && member(current, worker).automatic
    );
    assert!(!member(current, worker).manager);
    assert!(current.automatic_sources.contains(&role_source(worker)));
    rules(&client, id, vec![]).await?;
    let cleared = client.snapshot().await?;
    let current = group(&cleared, id);
    assert!(
        member(current, worker).explicit && member(current, worker).effective()
    );
    assert!(!member(current, worker).automatic);
    assert!(!member(current, third).effective());
    assert!(!member(current, third).automatic);
    assert!(current.automatic_rules.is_empty());
    assert!(current.automatic_sources.is_empty());
    rules(&client, id, automatic.clone()).await?;
    remove(&client, id, worker).await?;
    let settled = client.snapshot().await?;
    excluded(group(&settled, id), worker);
    assert_eq!(group(&settled, id).automatic_rules, automatic);
    assert_eq!(
        group(&settled, id).automatic_sources,
        vec![role_source(third)]
    );
    assert!(member(group(&settled, id), third).effective());
    assert_eq!(model.requests.borrow().len(), 2);
    closed(host.close().await);
    let (journal, reopened) = Journal::open(&path)?;
    persisted(&settled, &reopened);
    let client = host.start(root, model.clone(), journal, reopened).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let restored = client.snapshot().await?;
    assert_eq!(model.requests.borrow().len(), 2);
    persisted(&settled, &restored);
    excluded(group(&restored, id), worker);
    let revision = group(&restored, id).revision;
    let result = client
        .command(Command::Collaborate(Action::SetAutomaticRoles {
            group: id,
            revision: revision - 1,
            rules: automatic,
        }))
        .await;
    assert_eq!(
        result,
        Err(Error::Collaboration(Failure::Conflict {
            expected: revision - 1,
            actual: revision,
        }))
    );
    unchanged(restored, client.snapshot().await?);
    let before = client.snapshot().await?;
    let result = client
        .command(Command::Collaborate(Action::SetAutomaticRoles {
            group: id,
            revision,
            rules: vec![AutomaticRule {
                role: format!("{prefix}-unknown-role"),
                interests: vec![topic],
            }],
        }))
        .await;
    assert!(result.is_err(), "unknown role must fail: {result:?}");
    unchanged(before, client.snapshot().await?);
    closed(host.close().await);
    let (_journal, final_snapshot) = Journal::open(&path)?;
    persisted(&settled, &final_snapshot);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_delivery(
    snapshot: &Snapshot,
    model: &LocalModel,
    id: Id,
    coordinator: Id,
    worker: Id,
    message: Id,
    topic: &str,
    prefix: &str,
) {
    assert!(!group(snapshot, id).paused);
    assert!(snapshot.tasks.is_empty());
    assert_eq!(snapshot.collaboration.messages.len(), 1);
    let posted = &snapshot.collaboration.messages[0];
    assert_eq!((posted.id, posted.group), (message, id));
    assert_eq!(posted.author, Principal::User);
    assert_eq!(posted.text, topic);
    assert_eq!(
        (posted.root, posted.hops, posted.reply_to),
        (message, 0, None)
    );
    assert!(posted.blocks.is_empty());
    assert_eq!(posted.deliveries.len(), 1);
    let delivery = &posted.deliveries[0];
    assert_eq!(delivery.agent, worker);
    assert_eq!(delivery.session, snapshot.agents[&worker].session);
    let DeliveryState::Inserted { ordinal } = delivery.state else {
        panic!("expected inserted delivery: {:?}", delivery.state);
    };
    let turn = &snapshot.turns[&delivery.input];
    assert_eq!(turn.session, delivery.session);
    assert_eq!(turn.execution.assigned, Some(worker));
    assert_eq!(turn.execution.state, TaskState::Completed);
    assert_eq!(turn.execution.attempts.len(), 1);
    let run = &snapshot.runs[&turn.execution.attempts[0]];
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(run.agent, worker);
    assert_eq!(run.state, RunState::Completed);
    assert_eq!(run.error, None);
    assert_eq!(
        run.subject,
        ExecutionSubject::ConversationTurn(delivery.input)
    );
    assert_eq!(run.requests.len(), 2);
    let raw = &snapshot.sessions[&delivery.session].messages[ordinal];
    assert_eq!(raw.role, "user");
    assert_eq!(
        raw.content,
        format!("[group message={message} group={id} source=User]\n{topic}")
    );
    assert_eq!(raw.run, Some(run.id));
    assert!(raw.blocks.is_empty());
    assert_eq!(
        snapshot.collaboration.origins,
        vec![Origin {
            session: delivery.session,
            ordinal,
            group: id,
            message,
        }]
    );
    assert!(
        snapshot.sessions[&snapshot.agents[&coordinator].session]
            .messages
            .is_empty()
    );
    assert_eq!(snapshot.tools.len(), 1);
    let tool = &snapshot.tools[0];
    assert_eq!(tool.id, format!("{prefix}-pause"));
    assert_eq!(tool.agent, worker);
    assert_eq!(tool.run, run.id);
    assert_eq!(tool.name, "group.manage");
    assert_eq!(
        tool.error,
        Some(Error::Collaboration(Failure::PermissionDenied {
            group: id
        }))
    );
    let requests = model.requests.borrow();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].tools.iter().any(|t| t.name == "group.manage"));
    let source_header =
        format!("[group message={message} group={id} source=User]");
    let inputs: Vec<_> = requests[0]
        .messages
        .iter()
        .filter(|message| {
            message.role == "user"
                && message.run == Some(run.id)
                && message.content.lines().any(|line| line == source_header)
        })
        .collect();
    assert_eq!(inputs.len(), 1);
    let body = inputs[0]
        .content
        .split_once('\n')
        .filter(|(header, _)| header.starts_with("[source session="))
        .map_or(inputs[0].content.as_str(), |(_, body)| body);
    assert_eq!(
        body,
        format!("[group message={message} group={id} source=User]\n{topic}")
    );
    let result: Value = serde_json::to_value(&snapshot.tools).unwrap();
    assert!(result.to_string().contains("PermissionDenied"));
}
