//! 显式物化控制只能在空闲边界执行，不能改写已经发送的请求。
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct HeldModel {
    entered: Rc<Cell<bool>>,
}
impl Model for HeldModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let entered = self.entered.clone();
        Box::pin(async move {
            let _events = events;
            entered.set(true);
            cancel.cancelled().await;
            Err(Error::Cancelled)
        })
    }
}
#[tokio::test]
async fn flush_rejects_an_active_run_without_mutating_its_materialization() {
    tokio::task::LocalSet::new()
        .run_until(active_flush_scenario())
        .await;
}
async fn active_flush_scenario() {
    let root = tempfile::tempdir().unwrap();
    let entered = Rc::new(Cell::new(false));
    let model = Rc::new(HeldModel {
        entered: entered.clone(),
    }) as Rc<dyn Model>;
    let client = start(
        AgentSettings::demo(),
        BTreeMap::from([("held".into(), model)]),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "held".into(),
            role: "reviewer".into(),
            model: "held".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "held request".into(),
            acceptance: "explicit boundary".into(),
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
    tokio::time::timeout(Duration::from_secs(3), async {
        while !entered.get() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let before = client.snapshot().await.unwrap();
    let session = before.agents[&agent].session;
    let revision = before.sessions[&session].context_revision;
    let epoch = before.sessions[&session]
        .recovery
        .materialized
        .as_ref()
        .unwrap()
        .epoch;

    assert!(matches!(
        client.command(Command::FlushContext { agent }).await,
        Err(Error::InvalidTransition(_))
    ));
    let after = client.snapshot().await.unwrap();
    assert_eq!(after.sessions[&session].context_revision, revision);
    assert_eq!(
        after.sessions[&session]
            .recovery
            .materialized
            .as_ref()
            .unwrap()
            .epoch,
        epoch
    );
    assert_eq!(after.runs.values().next().unwrap().requests.len(), 1);

    client
        .command(Command::CancelCurrent { agent })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), client.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(client.application().executor().live_endpoints(), 0);
}
