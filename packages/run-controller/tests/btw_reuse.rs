//! 同一临时会话的串行续问和真实排空释放。
use magumu_run_controller::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

#[path = "btw_reuse/closing.rs"]
mod closing;
#[path = "btw_reuse/model_limit.rs"]
mod model_limit;

struct Controlled {
    requests: RefCell<Vec<ModelRequest>>,
    entered: tokio::sync::Notify,
    release: Rc<tokio::sync::Semaphore>,
    cancel_hold: RefCell<Option<Rc<tokio::sync::Semaphore>>>,
    cancelled: Rc<tokio::sync::Notify>,
}
impl Default for Controlled {
    fn default() -> Self {
        Self {
            requests: RefCell::new(vec![]),
            entered: tokio::sync::Notify::new(),
            release: Rc::new(tokio::sync::Semaphore::new(0)),
            cancel_hold: RefCell::new(None),
            cancelled: Rc::new(tokio::sync::Notify::new()),
        }
    }
}
impl Model for Controlled {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request);
        self.entered.notify_one();
        let release = self.release.clone();
        let hold = self.cancel_hold.borrow().clone();
        let cancelled = self.cancelled.clone();
        Box::pin(async move {
            tokio::select! {
                permit = release.acquire() => {
                    permit.map_err(|_| Error::Cancelled)?.forget();
                },
                _ = cancel.cancelled() => {
                    cancelled.notify_one();
                    if let Some(hold) = hold {
                        hold.acquire().await.unwrap().forget();
                        let _ = events.send(ModelEvent::Text(
                            "late old identity secret".into(),
                        )).await;
                        let _ = events.send(ModelEvent::Finished).await;
                        return Ok(());
                    }
                    return Err(Error::Cancelled);
                },
            }
            events
                .send(ModelEvent::Text("branch answer".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

#[tokio::test]
async fn queued_questions_share_history_and_close_drains_before_recreation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let root = tempfile::tempdir().unwrap();
                let model = Rc::new(Controlled::default());
                let path = root.path().join("journal.jsonl");
                let (journal, recovered) = Journal::open(&path).unwrap();
                let client = start(
                    AgentSettings::demo(),
                    BTreeMap::from([(
                        "demo".into(),
                        model.clone() as Rc<dyn Model>,
                    )]),
                    Tools::default(),
                    journal,
                    recovered,
                )
                .unwrap()
                .client;
                let agent = client
                    .command(Command::CreateAgent {
                        name: "source".into(),
                        role: "implementer".into(),
                        model: "demo".into(),
                        workspace: root.path().into(),
                    })
                    .await
                    .unwrap();
                let source =
                    client.snapshot().await.unwrap().agents[&agent].session;
                let run = client
                    .command(Command::StartBtw {
                        agent,
                        text: "first exact question".into(),
                    })
                    .await
                    .unwrap();
                tokio::time::timeout(
                    Duration::from_secs(5),
                    model.entered.notified(),
                )
                .await
                .expect("first model request");
                assert_private(&path);
                let session = client.snapshot().await.unwrap().subagents[&run]
                    .agent
                    .session;
                assert_eq!(
                    client
                        .command(Command::StartBtw {
                            agent,
                            text: "second\n  exact question".into(),
                        })
                        .await
                        .unwrap(),
                    run
                );
                assert_eq!(model.requests.borrow().len(), 1);
                model.release.add_permits(1);
                let entered = tokio::time::timeout(
                    Duration::from_secs(5),
                    model.entered.notified(),
                )
                .await;
                assert!(
                    entered.is_ok(),
                    "second request: {:?}",
                    client.snapshot().await.unwrap()
                );
                {
                    let requests = model.requests.borrow();
                    let messages = &requests[1].messages;
                    assert!(
                        messages
                            .iter()
                            .any(|m| m.content == "first exact question")
                    );
                    assert!(
                        messages.iter().any(|m| m.content == "branch answer")
                    );
                    assert!(
                        messages
                            .iter()
                            .any(|m| m.content == "second\n  exact question")
                    );
                }
                let state = client.snapshot().await.unwrap();
                let current = state.subagents.values().next().unwrap().run;
                assert_eq!(state.subagents.len(), 1);
                assert_eq!(state.subagents[&current].agent.session, session);
                assert!(state.sessions[&source].messages.is_empty());
                assert_ne!(current, run);
                assert_private(&path);
                model.release.add_permits(1);
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.subagents[&current].drained {
                        assert_eq!(
                            state.runs[&current].state,
                            RunState::Completed
                        );
                        break;
                    }
                    events.recv().await.unwrap();
                }
                let third = client
                    .command(Command::StartBtw {
                        agent,
                        text: "third after completion".into(),
                    })
                    .await
                    .unwrap();
                assert_ne!(third, current);
                assert_private(&path);
                tokio::time::timeout(
                    Duration::from_secs(5),
                    model.entered.notified(),
                )
                .await
                .expect("third model request");
                let state = client.snapshot().await.unwrap();
                assert_eq!(state.subagents[&third].agent.session, session);
                client.command(Command::CloseBtw { run }).await.unwrap();
                client.command(Command::CloseBtw { run }).await.unwrap();
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if !state.subagents.contains_key(&third) {
                        assert!(!state.sessions.contains_key(&session));
                        assert!(!state.runs.contains_key(&run));
                        assert!(state.sessions[&source].messages.is_empty());
                        break;
                    }
                    events.recv().await.unwrap();
                }
                let fresh = client
                    .command(Command::StartBtw {
                        agent,
                        text: "fresh".into(),
                    })
                    .await
                    .unwrap();
                assert_ne!(fresh, run);
                client.command(Command::CloseBtw { run }).await.unwrap();
                assert!(
                    client
                        .snapshot()
                        .await
                        .unwrap()
                        .subagents
                        .contains_key(&fresh)
                );
                tokio::time::timeout(
                    Duration::from_secs(5),
                    model.entered.notified(),
                )
                .await
                .expect("fresh request");
                client
                    .command(Command::StartBtw {
                        agent,
                        text: "discard on session replacement".into(),
                    })
                    .await
                    .unwrap();
                let count = model.requests.borrow().len();
                let replaced = client
                    .command(Command::ClearSession { agent })
                    .await
                    .unwrap();
                assert_ne!(replaced, source);
                let mut events = client.subscribe();
                loop {
                    let state = client.snapshot().await.unwrap();
                    if state.subagents[&fresh].drained {
                        assert_eq!(
                            state.runs[&fresh].state,
                            RunState::Cancelled
                        );
                        break;
                    }
                    events.recv().await.unwrap();
                }
                assert_eq!(model.requests.borrow().len(), count);
                client
                    .command(Command::CloseBtw { run: fresh })
                    .await
                    .unwrap();
                client.shutdown().await.unwrap();
                assert_private(&path);
                let (_, replay) = Journal::open(&path).unwrap();
                assert!(replay.subagents.is_empty());
                assert!(replay.sessions.values().all(|session| {
                    session.messages.iter().all(|message| {
                        !message.content.contains("exact question")
                            && !message.content.contains("branch answer")
                    })
                }));
            })
            .await
            .unwrap();
        })
        .await;
}

fn assert_private(path: &std::path::Path) {
    let bytes = std::fs::read_to_string(path).unwrap();
    assert!(!bytes.contains("exact question"));
    assert!(!bytes.contains("branch answer"));
    for line in bytes.lines() {
        let state: Snapshot = serde_json::from_str(line).unwrap();
        assert!(state.subagents.values().all(|domain| !domain.read_only));
    }
}
