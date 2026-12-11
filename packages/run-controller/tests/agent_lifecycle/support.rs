use magumu_run_controller::*;
use std::{cell::Cell, rc::Rc};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[allow(dead_code)]
#[path = "../mail_delivery/support.rs"]
mod mail;
pub use mail::{ProbeModel, add, config, start_client, wait};

/// 首次调用收到取消后仍持有受管调用，直到测试放行真实清理。
pub struct DrainingModel {
    pub entered: Rc<Notify>,
    pub cancelling: Rc<Notify>,
    pub release: Rc<Notify>,
    pub cleaned: Rc<Cell<bool>>,
    calls: Cell<usize>,
}
impl DrainingModel {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            entered: Rc::new(Notify::new()),
            cancelling: Rc::new(Notify::new()),
            release: Rc::new(Notify::new()),
            cleaned: Rc::new(Cell::new(false)),
            calls: Cell::new(0),
        })
    }
}
impl Model for DrainingModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let first = self.calls.get() == 0;
        self.calls.set(self.calls.get() + 1);
        let entered = self.entered.clone();
        let cancelling = self.cancelling.clone();
        let release = self.release.clone();
        let cleaned = self.cleaned.clone();
        Box::pin(async move {
            if first {
                entered.notify_one();
                cancel.cancelled().await;
                cancelling.notify_one();
                release.notified().await;
                cleaned.set(true);
                return Err(Error::Cancelled);
            }
            events
                .send(ModelEvent::Text("after-restart".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}

pub async fn message(client: &Client, agent: Id, text: &str) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: text.into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}

pub async fn stop(client: &Client, agent: Id) {
    client
        .command(Command::SetAgentEnabled {
            agent,
            enabled: false,
        })
        .await
        .unwrap();
}

pub async fn notified(notify: &Notify) {
    tokio::time::timeout(std::time::Duration::from_secs(10), notify.notified())
        .await
        .expect("本地生命周期观察超时");
}

pub struct DrainingTool(pub Rc<DrainingModel>);
impl Tool for DrainingTool {
    fn execute(
        &self,
        context: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        let probe = self.0.clone();
        Box::pin(async move {
            probe.entered.notify_one();
            context.cancel.cancelled().await;
            probe.cancelling.notify_one();
            probe.release.notified().await;
            probe.cleaned.set(true);
            Err(Error::Cancelled)
        })
    }
}
