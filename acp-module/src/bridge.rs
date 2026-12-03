//! Send SDK 回调与原协调器的有界桥；所有 ABI 请求共用短时通道。
use agent_client_protocol::{Error, Result};
use composition_compat::portable::CallContext;
use magumu_orchestration::{
    Command, Id, ImageRef, Snapshot,
    module_capabilities::{
        attachments::AttachmentsClient, coordinator::CoordinatorSessionClient,
    },
};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone)]
pub(crate) struct Bridge {
    tx: mpsc::Sender<Action>,
}
enum Action {
    Cancel(Id, oneshot::Sender<Result<()>>),
    Command(Box<Command>, oneshot::Sender<Result<Id>>),
    Snapshot(oneshot::Sender<Result<Snapshot>>),
    Durable(oneshot::Sender<Result<Snapshot>>),
    Image(Vec<u8>, oneshot::Sender<Result<ImageRef>>),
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
                    Action::Snapshot(reply) => {
                        let _ =
                            reply.send(flatten(session.snapshot(None).await));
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
    pub(crate) async fn snapshot(
        &self,
        after: Option<u64>,
    ) -> Result<Snapshot> {
        loop {
            let (tx, rx) = oneshot::channel();
            self.tx.send(Action::Snapshot(tx)).await.map_err(closed)?;
            let snapshot = rx.await.map_err(closed)??;
            if after.is_none_or(|sequence| snapshot.sequence > sequence) {
                return Ok(snapshot);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
    pub(crate) async fn durable(&self) -> Result<Snapshot> {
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
    result: composition_compat::Result<magumu_orchestration::Result<T>>,
) -> Result<T> {
    result.map_err(closed)?.map_err(business)
}
pub(crate) fn business(error: magumu_orchestration::Error) -> Error {
    Error::internal_error().data(serde_json::json!({"kind": error.kind()}))
}
fn closed(_: impl std::fmt::Display) -> Error {
    Error::internal_error().data("Coordinator connection closed")
}
