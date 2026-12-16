//! Send SDK 回调与原协调器的有界桥；所有 ABI 请求共用短时通道。
use agent_client_protocol::{Error, Result};
use composition_compat::portable::CallContext;
use magumu_session_api::{
    Command, Id, ImageRef,
    module_capabilities::{
        attachments::AttachmentsClient,
        coordinator::{CoordinatorSessionClient, PromptTurn},
    },
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const POLL_INTERVAL: Duration = Duration::from_millis(5);
type Reply<T> = oneshot::Sender<Result<T>>;

#[derive(Clone)]
pub(crate) struct Bridge {
    tx: mpsc::Sender<Action>,
}
enum Action {
    Cancel(Id, Reply<()>),
    Command(Box<Command>, Reply<Id>),
    PromptTurn(Id, Id, Option<u64>, Reply<Option<PromptTurn>>),
    AgentBusy(Id, Reply<bool>),
    Durable(Reply<()>),
    Image(Vec<u8>, Reply<ImageRef>),
}
impl Bridge {
    pub(crate) fn new(
        context: CallContext,
        session: CoordinatorSessionClient,
        attachments: AttachmentsClient,
        lane: crate::io::Lane,
    ) -> (Self, impl Future<Output = ()>) {
        let (tx, mut rx) = mpsc::channel(32);
        let pump = async move {
            let session = session.in_context(context.clone());
            let attachments = attachments.in_context(context);
            while let Some(action) = rx.recv().await {
                let _turn = lane.lock().await;
                match action {
                    Action::Cancel(id, reply) => {
                        let _ = reply
                            .send(flatten(session.cancel_current(id).await));
                    }
                    Action::Command(command, reply) => {
                        let _ = reply
                            .send(flatten(session.command(*command).await));
                    }
                    Action::PromptTurn(agent, turn, after, reply) => {
                        let _ = reply.send(flatten(
                            session.prompt_turn(agent, turn, after).await,
                        ));
                    }
                    Action::AgentBusy(agent, reply) => {
                        let _ = reply
                            .send(flatten(session.agent_busy(agent).await));
                    }
                    Action::Durable(reply) => {
                        let _ = reply.send(flatten(session.durable().await));
                    }
                    Action::Image(bytes, reply) => {
                        let _ = reply.send(flatten(
                            attachments
                                .import(bytes, "ACP用户图片".into())
                                .await,
                        ));
                    }
                }
            }
        };
        (Self { tx }, pump)
    }
    pub(crate) async fn cancel_current(&self, id: Id) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Action::Cancel(id, tx)).await.map_err(closed)?;
        rx.await.map_err(closed)?
    }
    pub(crate) async fn command(&self, command: Command) -> Result<Id> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Action::Command(Box::new(command), tx))
            .await
            .map_err(closed)?;
        rx.await.map_err(closed)?
    }
    pub(crate) async fn prompt_turn(
        &self,
        agent: Id,
        turn: Id,
        after: Option<u64>,
    ) -> Result<PromptTurn> {
        loop {
            let (tx, rx) = oneshot::channel();
            self.tx
                .send(Action::PromptTurn(agent, turn, after, tx))
                .await
                .map_err(closed)?;
            if let Some(turn) = rx.await.map_err(closed)?? {
                return Ok(turn);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
    pub(crate) async fn wait_idle(&self, agent: Id) -> Result<()> {
        loop {
            let (tx, rx) = oneshot::channel();
            self.tx
                .send(Action::AgentBusy(agent, tx))
                .await
                .map_err(closed)?;
            if !rx.await.map_err(closed)?? {
                return Ok(());
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
    pub(crate) async fn durable(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Action::Durable(tx)).await.map_err(closed)?;
        rx.await.map_err(closed)?
    }
    pub(crate) async fn image(&self, bytes: Vec<u8>) -> Result<ImageRef> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Action::Image(bytes, tx))
            .await
            .map_err(closed)?;
        rx.await.map_err(closed)?
    }
}
fn flatten<T>(
    result: composition_compat::Result<magumu_session_api::Result<T>>,
) -> Result<T> {
    result.map_err(closed)?.map_err(business)
}
pub(crate) fn business(error: magumu_session_api::Error) -> Error {
    Error::internal_error().data(serde_json::json!({"kind": error.kind()}))
}
fn closed(_: impl std::fmt::Display) -> Error {
    Error::internal_error().data("Coordinator connection closed")
}
