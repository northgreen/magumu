//! Explicit retry preserves one delivery identity across blocked and replaced sessions.
use futures_util::FutureExt;
use magumu_run_controller::collaboration::{
    Action, Budget, Delivery, DeliveryBlock, DeliveryState, Failure,
    GroupMessage, Mention, Origin,
};
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{
    cell::RefCell, collections::BTreeMap, panic::AssertUnwindSafe, path::Path,
    rc::Rc, time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

struct CountingModel {
    requests: RefCell<Vec<ModelRequest>>,
    stop: CancellationToken,
}

impl Model for CountingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request);
        let stop = self.stop.clone();
        Box::pin(async move {
            for event in
                [ModelEvent::Text("received".into()), ModelEvent::Finished]
            {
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
        models: &[Rc<CountingModel>; 2],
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
        let models = BTreeMap::from([
            ("a".into(), models[0].clone() as Rc<dyn Model>),
            ("b".into(), models[1].clone() as Rc<dyn Model>),
        ]);
        let client = start_in_application(
            app, config, models, tools, journal, snapshot,
        )?
        .client;
        self.client = Some(client.clone());
        Ok(client)
    }

    async fn close(&mut self) -> Closed {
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
    group: Id,
    message: Id,
    b: Id,
    blocked: Snapshot,
    after_disabled_error: Snapshot,
    disabled_error: Result<Id>,
    enabled: Snapshot,
    unknown_error: Result<Id>,
    after_unknown_error: Snapshot,
    first_result: Id,
    first: Snapshot,
    duplicate_error: Result<Id>,
    after_duplicate_error: Snapshot,
    cleared: Snapshot,
    second_result: Id,
    second: Snapshot,
    restored: Snapshot,
    recovered: Snapshot,
    counts: Vec<[usize; 2]>,
    first_close: Closed,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn blocked_delivery_retry_is_explicit_idempotent_and_recoverable(prefix in "[a-z]{8,20}") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(prefix)));
    }
}

async fn scenario(prefix: String) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("retry.jsonl");
    let text = format!("retry-body-{prefix}");
    let stop = CancellationToken::new();
    let models = std::array::from_fn(|_| {
        Rc::new(CountingModel {
            requests: RefCell::new(Vec::new()),
            stop: stop.clone(),
        })
    });
    let mut host = Host::default();
    let outcome = AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(16),
        exercise(&mut host, root.path(), &models, &prefix, &text),
    ))
    .catch_unwind()
    .await;
    stop.cancel();
    let closed = host.close().await;
    check_closed(&closed);
    let evidence = match outcome {
        Ok(Ok(Ok(evidence))) => evidence,
        Ok(Ok(Err(error))) => panic!("retry scenario failed: {error:?}"),
        Ok(Err(error)) => panic!("retry scenario timed out: {error}"),
        Err(panic) => std::panic::resume_unwind(panic),
    };
    check_closed(&evidence.first_close);
    check_evidence(&evidence, &models, &text);
    check_action_contract(&evidence);
    let (journal, reopened) = Journal::open(&path).unwrap();
    check_persisted(&evidence.second, &reopened);
    drop(journal);
}

async fn exercise(
    host: &mut Host,
    root: &Path,
    models: &[Rc<CountingModel>; 2],
    prefix: &str,
    text: &str,
) -> Result<Evidence> {
    let path = root.join("retry.jsonl");
    let (journal, snapshot) = Journal::open(&path)?;
    let client = host.start(root, models, journal, snapshot).await?;
    let a = create_agent(&client, root, "a").await?;
    let b = create_agent(&client, root, "b").await?;
    client
        .command(Command::SetAgentEnabled {
            agent: b,
            enabled: false,
        })
        .await?;
    let group = client
        .command(Command::Collaborate(Action::Create {
            name: prefix.into(),
            coordinator: a,
            members: vec![a, b],
            budget: Budget::default(),
        }))
        .await?;
    let message = client
        .command(Command::Collaborate(Action::Post {
            group,
            text: text.into(),
            blocks: Vec::new(),
            mentions: vec![Mention::Agent { agent: b }],
            reply_to: None,
        }))
        .await?;
    let blocked = client.snapshot().await?;
    let mut counts = vec![request_counts(models)];
    let retry = Action::Retry {
        group,
        message,
        agent: b,
    };
    let disabled_error =
        client.command(Command::Collaborate(retry.clone())).await;
    let after_disabled_error = client.snapshot().await?;
    counts.push(request_counts(models));
    client
        .command(Command::SetAgentEnabled {
            agent: b,
            enabled: true,
        })
        .await?;
    let enabled = client.snapshot().await?;
    counts.push(request_counts(models));
    // The group id is allocated separately from every message id.
    let unknown_error = client
        .command(Command::Collaborate(Action::Retry {
            group,
            message: group,
            agent: b,
        }))
        .await;
    let after_unknown_error = client.snapshot().await?;
    let first_result =
        client.command(Command::Collaborate(retry.clone())).await?;
    let first = idle(&client, 1).await?;
    counts.push(request_counts(models));
    let duplicate_error =
        client.command(Command::Collaborate(retry.clone())).await;
    let after_duplicate_error = client.snapshot().await?;
    counts.push(request_counts(models));
    client.command(Command::ClearSession { agent: b }).await?;
    let cleared = client.snapshot().await?;
    counts.push(request_counts(models));
    let second_result = client.command(Command::Collaborate(retry)).await?;
    let second = idle(&client, 2).await?;
    counts.push(request_counts(models));
    let first_close = host.close().await;
    drop(client);
    let (journal, restored) = Journal::open(&path)?;
    let recovered_client =
        host.start(root, models, journal, restored.clone()).await?;
    recovered_client.snapshot().await?;
    counts.push(request_counts(models));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let recovered = recovered_client.snapshot().await?;
    counts.push(request_counts(models));
    Ok(Evidence {
        group,
        message,
        b,
        blocked,
        after_disabled_error,
        disabled_error,
        enabled,
        unknown_error,
        after_unknown_error,
        first_result,
        first,
        duplicate_error,
        after_duplicate_error,
        cleared,
        second_result,
        second,
        restored,
        recovered,
        counts,
        first_close,
    })
}

async fn create_agent(client: &Client, root: &Path, name: &str) -> Result<Id> {
    client
        .command(Command::CreateAgent {
            name: name.into(),
            role: "implementer".into(),
            model: name.into(),
            workspace: root.into(),
        })
        .await
}

async fn idle(client: &Client, turns: usize) -> Result<Snapshot> {
    let mut events = client.subscribe();
    loop {
        let snapshot = client.snapshot().await?;
        if snapshot
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty())
            && snapshot.turns.len() == turns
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

fn request_counts(models: &[Rc<CountingModel>; 2]) -> [usize; 2] {
    models.each_ref().map(|model| model.requests.borrow().len())
}

fn check_closed(closed: &Closed) {
    assert!(closed.client.is_ok(), "{closed:?}");
    assert!(closed.application.is_ok(), "{closed:?}");
    assert_eq!(closed.endpoints, 0, "{closed:?}");
}

fn original(snapshot: &Snapshot, message: Id) -> &GroupMessage {
    assert_eq!(snapshot.collaboration.messages.len(), 1);
    snapshot
        .collaboration
        .messages
        .iter()
        .find(|item| item.id == message)
        .unwrap()
}

fn delivery(snapshot: &Snapshot, message: Id, agent: Id) -> &Delivery {
    let record = original(snapshot, message);
    assert_eq!(record.deliveries.len(), 1);
    let delivery = &record.deliveries[0];
    assert_eq!(delivery.agent, agent);
    delivery
}

fn check_same_state(before: &Snapshot, after: &Snapshot) {
    let mut before = before.clone();
    let mut after = after.clone();
    before.components.clear();
    after.components.clear();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
}

fn check_persisted(before: &Snapshot, after: &Snapshot) {
    assert_eq!(before.collaboration, after.collaboration);
    assert_eq!(before.sessions.len(), after.sessions.len());
    for (id, session) in &before.sessions {
        assert_eq!(
            serde_json::to_value(&session.messages).unwrap(),
            serde_json::to_value(&after.sessions[id].messages).unwrap()
        );
    }
}

fn check_evidence(e: &Evidence, models: &[Rc<CountingModel>; 2], text: &str) {
    assert_eq!(
        e.counts,
        vec![
            [0, 0],
            [0, 0],
            [0, 0],
            [0, 1],
            [0, 1],
            [0, 1],
            [0, 2],
            [0, 2],
            [0, 2],
        ]
    );
    assert_eq!(request_counts(models), [0, 2]);
    assert!(e.blocked.turns.is_empty());
    assert!(e.blocked.runs.is_empty());
    assert!(e.blocked.collaboration.origins.is_empty());
    assert!(
        e.blocked
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty())
    );
    let blocked = delivery(&e.blocked, e.message, e.b);
    assert_eq!(
        blocked.state,
        DeliveryState::Blocked {
            reason: DeliveryBlock::Disabled
        }
    );
    assert_eq!(
        e.disabled_error,
        Err(Error::InvalidTransition("接收者尚未启用".into()))
    );
    check_same_state(&e.blocked, &e.after_disabled_error);
    assert!(e.enabled.agents[&e.b].enabled);
    assert_eq!(delivery(&e.enabled, e.message, e.b), blocked);
    assert!(e.enabled.turns.is_empty());
    assert_eq!(
        e.unknown_error,
        Err(Error::Collaboration(Failure::UnknownMessage {
            message: e.group
        }))
    );
    check_same_state(&e.enabled, &e.after_unknown_error);
    assert_eq!(e.first_result, e.message);
    assert_eq!(e.second_result, e.message);
    let first = delivery(&e.first, e.message, e.b);
    assert_ne!(first.input, blocked.input);
    assert_eq!(first.session, e.first.agents[&e.b].session);
    assert_eq!(first.session, blocked.session);
    assert_eq!(
        e.duplicate_error,
        Err(Error::InvalidTransition("已插入的投递不会重复发送".into()))
    );
    check_same_state(&e.first, &e.after_duplicate_error);
    let cleared = delivery(&e.cleared, e.message, e.b);
    assert_eq!(
        cleared.state,
        DeliveryState::Blocked {
            reason: DeliveryBlock::SessionChanged
        }
    );
    assert_eq!(
        (cleared.input, cleared.session),
        (first.input, first.session)
    );
    assert_ne!(e.cleared.agents[&e.b].session, first.session);
    assert_eq!(
        serde_json::to_value(&e.first.sessions[&first.session].messages)
            .unwrap(),
        serde_json::to_value(&e.cleared.sessions[&first.session].messages)
            .unwrap()
    );
    let second = delivery(&e.second, e.message, e.b);
    assert_ne!(second.input, first.input);
    assert_ne!(second.input, blocked.input);
    assert_eq!(second.session, e.cleared.agents[&e.b].session);
    assert_ne!(second.session, first.session);
    check_inserted(e, &e.first, first, text);
    check_inserted(e, &e.second, second, text);
    let mut expected_origins = e.first.collaboration.origins.clone();
    let DeliveryState::Inserted { ordinal } = second.state else {
        panic!("second delivery: {second:?}")
    };
    expected_origins.push(Origin {
        session: second.session,
        ordinal,
        group: e.group,
        message: e.message,
    });
    assert_eq!(e.second.collaboration.origins, expected_origins);
    assert_eq!(expected_origins.len(), 2);
    for snapshot in [
        &e.after_disabled_error,
        &e.enabled,
        &e.first,
        &e.cleared,
        &e.second,
        &e.restored,
        &e.recovered,
    ] {
        let mut record = original(snapshot, e.message).clone();
        record.deliveries = original(&e.blocked, e.message).deliveries.clone();
        assert_eq!(record, *original(&e.blocked, e.message));
        assert!(snapshot.tools.is_empty());
        assert!(snapshot.tasks.is_empty());
    }
    for session in [first.session, second.session] {
        let messages = &e.second.sessions[&session].messages;
        assert_eq!(
            messages
                .iter()
                .filter(
                    |item| item.role == "user" && item.content.ends_with(text)
                )
                .count(),
            1
        );
    }
    assert_eq!(
        serde_json::to_value(&e.first.sessions[&first.session].messages)
            .unwrap(),
        serde_json::to_value(&e.second.sessions[&first.session].messages)
            .unwrap()
    );
    for request in models[1].requests.borrow().iter() {
        assert_eq!(
            serde_json::to_string(&request.messages)
                .unwrap()
                .matches(text)
                .count(),
            1
        );
    }
    check_persisted(&e.second, &e.restored);
    check_persisted(&e.second, &e.recovered);
    assert!(
        e.recovered
            .agents
            .values()
            .all(|agent| agent.current.is_none() && agent.queue.is_empty())
    );
}

fn check_inserted(
    e: &Evidence,
    snapshot: &Snapshot,
    delivery: &Delivery,
    text: &str,
) {
    let DeliveryState::Inserted { ordinal } = delivery.state else {
        panic!("delivery: {delivery:?}")
    };
    let turn = &snapshot.turns[&delivery.input];
    assert_eq!(turn.session, delivery.session);
    assert_eq!(turn.execution.assigned, Some(e.b));
    assert_eq!(turn.execution.state, TaskState::Completed);
    assert_eq!(turn.execution.attempts.len(), 1);
    let run = &snapshot.runs[&turn.execution.attempts[0]];
    assert_eq!(
        run.subject,
        ExecutionSubject::ConversationTurn(delivery.input)
    );
    assert_eq!(run.requests.len(), 1);
    let raw = &snapshot.sessions[&delivery.session].messages[ordinal];
    assert_eq!(raw.role, "user");
    assert_eq!(
        raw.content,
        format!(
            "[group message={} group={} source=User]\n{}",
            e.message, e.group, text
        )
    );
    assert_eq!(raw.run, Some(run.id));
    assert!(snapshot.collaboration.origins.contains(&Origin {
        session: delivery.session,
        ordinal,
        group: e.group,
        message: e.message,
    }));
}

fn check_action_contract(e: &Evidence) {
    let action = Action::Retry {
        group: e.group,
        message: e.message,
        agent: e.b,
    };
    let value = serde_json::to_value(&action).unwrap();
    assert_eq!(
        serde_json::from_value::<Action>(value.clone()).unwrap(),
        action
    );
    for field in ["caller", "source"] {
        let mut outer = value.clone();
        outer
            .as_object_mut()
            .unwrap()
            .insert(field.into(), serde_json::json!("User"));
        assert!(
            serde_json::from_value::<Action>(outer).is_err(),
            "outer {field}"
        );
        let mut inner = value.clone();
        inner["value"]
            .as_object_mut()
            .unwrap()
            .insert(field.into(), serde_json::json!("User"));
        assert!(
            serde_json::from_value::<Action>(inner).is_err(),
            "inner {field}"
        );
    }
}
