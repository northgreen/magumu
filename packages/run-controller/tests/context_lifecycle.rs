//! 长等待的摘要不能阻塞Actor，关闭必须取消并排空受管生成。
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

struct WaitingHistorian {
    started: Rc<Notify>,
    cancelled: Rc<Cell<bool>>,
}
impl Model for WaitingHistorian {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.started.notify_one();
        let cancelled = self.cancelled.clone();
        Box::pin(async move {
            cancel.cancelled().await;
            cancelled.set(true);
            drop(events);
            Err(Error::Cancelled)
        })
    }
}

#[tokio::test]
async fn slow_historian_keeps_snapshot_responsive_and_shutdown_drains_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let started = Rc::new(Notify::new());
            let cancelled = Rc::new(Cell::new(false));
            let model = WaitingHistorian {
                started: started.clone(),
                cancelled: cancelled.clone(),
            };
            let models = BTreeMap::from([(
                "test".into(),
                Rc::new(model) as Rc<dyn Model>,
            )]);
            let mut snapshot = Snapshot {
                next_id: 2,
                ..Default::default()
            };
            snapshot.agents.insert(
                1,
                Agent {
                    backend: None,
                    id: 1,
                    name: "synthetic".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: root.path().into(),
                    session: 2,
                    current: None,
                    queue: vec![],
                    revision: 0,
                    enabled: true,
                },
            );
            snapshot.sessions.insert(
                2,
                Session {
                    id: 2,
                    messages: (0..8)
                        .map(|_| Message::text("assistant", "合成原文"))
                        .collect(),
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                    recovery: RecoveryState::default(),
                },
            );
            let client = start(
                AgentSettings::demo(),
                models,
                Tools::default(),
                Journal::memory(),
                snapshot,
            )
            .unwrap()
            .client;
            client
                .command(Command::Compress { agent: 1 })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), started.notified())
                .await
                .unwrap();
            let during =
                tokio::time::timeout(Duration::from_secs(1), client.snapshot())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(during.sessions[&2].recovery.compartments.is_empty());
            assert!(matches!(
                client.command(Command::Compress { agent: 1 }).await,
                Err(Error::InvalidTransition(_))
            ));
            tokio::time::timeout(Duration::from_secs(5), client.shutdown())
                .await
                .unwrap()
                .unwrap();
            assert!(
                cancelled.get(),
                "Coordinator shutdown returned before its Historian drained"
            );
        })
        .await;
}
