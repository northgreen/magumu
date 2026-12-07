//! 默认值发布与在途Run隔离，使用受管模型真实取消和请求记录观测。
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
struct Waiting {
    entered: Rc<Notify>,
    calls: Rc<Cell<usize>>,
}
impl Model for Waiting {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.calls.set(self.calls.get() + 1);
        let entered = self.entered.clone();
        Box::pin(async move {
            events
                .send(ModelEvent::Text("inflight-original".into()))
                .await
                .map_err(|_| Error::Cancelled)?;
            entered.notify_one();
            cancel.cancelled().await;
            Err(Error::Cancelled)
        })
    }
}
#[tokio::test(flavor = "current_thread")]
async fn default_change_keeps_original_run_and_never_replays_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let entered = Rc::new(Notify::new());
            let calls = Rc::new(Cell::new(0));
            let models = BTreeMap::from([
                (
                    "first/org/model".into(),
                    Rc::new(Waiting {
                        entered: entered.clone(),
                        calls: calls.clone(),
                    }) as Rc<dyn Model>,
                ),
                (
                    "second/model".into(),
                    Rc::new(ScriptedModel(Default::default())) as Rc<dyn Model>,
                ),
            ]);
            let client = start(
                AgentSettings::demo(),
                models,
                Tools::default(),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let agent = client
                .command(Command::CreateAgent {
                    name: "inflight".into(),
                    role: "reviewer".into(),
                    model: "first/org/model".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::CreateTask {
                    title: "fixture".into(),
                    acceptance: "fixture".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await
                .unwrap();
            client
                .command(Command::Assign {
                    task,
                    agent,
                    revision: 0,
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .unwrap();
            client
                .command(Command::SetDefaultModel("second/model".into()))
                .await
                .unwrap();
            let snapshot = client.snapshot().await.unwrap();
            assert_eq!(snapshot.agents[&agent].model, "first/org/model");
            assert_eq!(snapshot.runs.len(), 1);
            assert_eq!(calls.get(), 1);
            let run = snapshot.runs.values().next().unwrap();
            assert_eq!(run.requests[0].model, "first/org/model");
            assert!(matches!(
                client
                    .command(Command::ChangeModel {
                        agent,
                        model: "second/model".into(),
                    })
                    .await,
                Err(Error::InvalidTransition(_))
            ));
            let future = client
                .command(Command::CreateAgent {
                    name: "future".into(),
                    role: "reviewer".into(),
                    model: String::new(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            assert_eq!(
                client.snapshot().await.unwrap().agents[&future].model,
                "second/model"
            );
            client
                .command(Command::CancelCurrent { agent })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if client.snapshot().await.unwrap().agents[&agent]
                        .current
                        .is_none()
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(calls.get(), 1);
            assert_eq!(client.snapshot().await.unwrap().runs.len(), 1);
            client.shutdown().await.unwrap();
        })
        .await;
}
