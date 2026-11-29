//! 有界 Send/LocalSet 桥；只把既有 Client 操作转交原协调器。
use agent_client_protocol::{Error, Result};
use magumu_agent::{Client, Command, Id, Snapshot};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct Bridge {
    tx: mpsc::Sender<Action>,
}

enum Action {
    Cancel(Id, oneshot::Sender<Result<()>>),
    Command(Command, oneshot::Sender<Result<Id>>),
    Snapshot(Option<u64>, oneshot::Sender<Result<Snapshot>>),
    Durable(oneshot::Sender<Result<Snapshot>>),
}

impl Bridge {
    /// 取消通知与Prompt排空可并发；仅已确认idle的原Agent视为幂等完成。
    pub(crate) async fn cancel_current(&self, agent: Id) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Action::Cancel(agent, tx))
            .await
            .map_err(closed)?;
        rx.await.map_err(closed)?
    }
    pub(crate) fn new(client: Client) -> (Self, impl Future<Output = ()>) {
        let (tx, mut rx) = mpsc::channel(32);
        let pump = async move {
            let stop = CancellationToken::new();
            let mut pending = Vec::new();
            while let Some(action) = rx.recv().await {
                let client = client.clone();
                let stop = stop.clone();
                pending.push(tokio::task::spawn_local(async move {
                    dispatch(client, action, stop).await;
                }));
                pending.retain(|task| !task.is_finished());
            }
            stop.cancel();
            for task in pending {
                let _ = task.await;
            }
        };
        (Self { tx }, pump)
    }

    pub(crate) async fn command(&self, command: Command) -> Result<Id> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Action::Command(command, tx))
            .await
            .map_err(closed)?;
        rx.await.map_err(closed)?
    }

    pub(crate) async fn snapshot(&self, after: Option<u64>) -> Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Action::Snapshot(after, tx))
            .await
            .map_err(closed)?;
        rx.await.map_err(closed)?
    }

    pub(crate) async fn durable(&self) -> Result<Snapshot> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Action::Durable(tx)).await.map_err(closed)?;
        rx.await.map_err(closed)?
    }
}

async fn dispatch(client: Client, action: Action, stop: CancellationToken) {
    match action {
        Action::Cancel(agent, reply) => {
            let result = match client.command(Command::CancelCurrent { agent }).await {
                Ok(_) => Ok(()),
                Err(magumu_agent::Error::InvalidTransition(_)) => match client.snapshot().await {
                    Ok(snapshot)
                        if snapshot
                            .agents
                            .get(&agent)
                            .is_some_and(|agent| agent.current.is_none()) =>
                    {
                        Ok(())
                    }
                    Ok(_) => Err(agent_client_protocol::Error::internal_error()
                        .data("ACP cancellation state conflict")),
                    Err(error) => Err(business(error)),
                },
                Err(error) => Err(business(error)),
            };
            let _ = reply.send(result);
        }
        Action::Durable(reply) => {
            let _ = reply.send(client.durable_snapshot().await.map_err(business));
        }
        Action::Command(command, reply) => {
            let _ = reply.send(client.command(command).await.map_err(business));
        }
        Action::Snapshot(after, reply) => {
            let mut events = client.subscribe();
            let result = async {
                loop {
                    let snapshot = client.snapshot().await.map_err(business)?;
                    if after.is_none_or(|sequence| snapshot.sequence > sequence) {
                        return Ok(snapshot);
                    }
                    tokio::select! {
                        _ = stop.cancelled() => return Err(closed("closed")),
                        event = events.recv() => {
                            if matches!(event,
                                Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                                return Err(closed("closed"));
                            }
                        }
                    }
                }
            }
            .await;
            let _ = reply.send(result);
        }
    }
}

pub(crate) fn business(error: magumu_agent::Error) -> Error {
    Error::internal_error().data(serde_json::json!({"kind": error.kind()}))
}

fn closed(_: impl std::fmt::Display) -> Error {
    Error::internal_error().data("Coordinator connection closed")
}
