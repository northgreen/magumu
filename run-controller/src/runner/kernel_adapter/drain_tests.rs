use super::*;
use crate::*;
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::{Notify, mpsc};

struct InvalidThenDrain {
    cancelled: mpsc::UnboundedSender<()>,
    release: Rc<Notify>,
    after_send: bool,
}
impl Model for InvalidThenDrain {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let cancelled = self.cancelled.clone();
        let release = self.release.clone();
        let after_send = self.after_send;
        Box::pin(async move {
            events
                .send(ModelEvent::Text("accepted partial".into()))
                .await
                .map_err(|_| Error::Interrupted)?;
            let replay = ModelReplay {
                domain: "drain-probe".into(),
                items: vec![],
                summary: vec![],
            };
            for _ in 0..2 {
                events
                    .send(ModelEvent::Replay(replay.clone()))
                    .await
                    .map_err(|_| Error::Interrupted)?;
            }
            cancel.cancelled().await;
            cancelled.send(()).unwrap();
            release.notified().await;
            Err(if after_send {
                Error::NetworkAuditAfterSend
            } else {
                Error::Cancelled
            })
        })
    }
}

#[tokio::test]
async fn invalid_stream_cancels_and_awaits_accepted_generation_cleanup() {
    invalid_stream_drains_before_failure(false).await;
}

#[tokio::test]
async fn after_send_overrides_stream_rejection_after_generation_cleanup() {
    invalid_stream_drains_before_failure(true).await;
}

async fn invalid_stream_drains_before_failure(after_send: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (cancelled, mut received) = mpsc::unbounded_channel();
            let release = Rc::new(Notify::new());
            let client = start(
                config::AgentSettings::demo(),
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(InvalidThenDrain {
                        cancelled,
                        release: release.clone(),
                        after_send,
                    }) as Rc<dyn Model>,
                )]),
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "drain".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "drain".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), received.recv())
                .await
                .unwrap()
                .unwrap();
            let before = client.snapshot().await.unwrap();
            assert_eq!(before.agents[&agent].current, Some(turn));
            assert!(before.runs.values().all(|run| !matches!(
                run.state,
                RunState::Completed | RunState::Failed | RunState::Cancelled,
            )));
            release.notify_one();
            let after = tokio::time::timeout(Duration::from_secs(5), async {
                let mut events = client.subscribe();
                loop {
                    let snapshot = client.snapshot().await.unwrap();
                    if snapshot.agents[&agent].current.is_none() {
                        break snapshot;
                    }
                    events.recv().await.unwrap();
                }
            })
            .await
            .unwrap();
            let session = &after.sessions[&after.agents[&agent].session];
            assert!(session.messages.iter().any(|message| {
                message.role == "assistant"
                    && message.content == "accepted partial"
            }));
            let run = after.runs.values().next().unwrap();
            if after_send {
                assert_eq!(
                    run.requests[0].failure,
                    Some(Error::NetworkAuditAfterSend)
                );
            } else {
                assert!(matches!(
                    run.requests[0].failure,
                    Some(Error::Protocol(_))
                ));
            }
            client.shutdown().await.unwrap();
        })
        .await;
}
