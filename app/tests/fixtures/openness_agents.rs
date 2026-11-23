//! 真正的Coordinator四agent/四Run：本地Model保持生成，取消一项并正常完成其余三项
use next_agent::*;
use std::{cell::Cell, collections::BTreeMap, path::Path, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

struct HoldingModel {
    active: Rc<Cell<u64>>,
    cancelled: Rc<Cell<u64>>,
    release: CancellationToken,
}
struct Flight(Rc<Cell<u64>>);
impl Drop for Flight {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
impl Model for HoldingModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.active.set(self.active.get() + 1);
        let guard = Flight(self.active.clone());
        let cancelled = self.cancelled.clone();
        let release = self.release.clone();
        Box::pin(async move {
            let _guard = guard;
            events
                .send(ModelEvent::Text("local-soak-active".into()))
                .await
                .map_err(|_| Error::Interrupted)?;
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    cancelled.set(cancelled.get() + 1);
                    Err(Error::Cancelled)
                }
                _ = release.cancelled() => {
                    events.send(ModelEvent::Finished).await.map_err(|_| Error::Interrupted)
                }
            }
        })
    }
}
pub struct Agents {
    client: Client,
    active: Rc<Cell<u64>>,
    cancelled: Rc<Cell<u64>>,
    release: CancellationToken,
    tasks: Vec<Id>,
}
impl Agents {
    pub async fn start(app: &composition_host::Application, workspace: &Path) -> Self {
        let active = Rc::new(Cell::new(0));
        let cancelled = Rc::new(Cell::new(0));
        let release = CancellationToken::new();
        let model: Rc<dyn Model> = Rc::new(HoldingModel {
            active: active.clone(),
            cancelled: cancelled.clone(),
            release: release.clone(),
        });
        let config = Config {
            max_per_model: 4,
            ..Config::demo()
        };
        let client = start_in_application(
            app.clone(),
            config,
            BTreeMap::from([("demo".into(), model)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        let mut tasks = Vec::new();
        for index in 0..4 {
            let agent = client
                .command(Command::CreateAgent {
                    name: format!("soak-agent-{index}"),
                    role: "reviewer".into(),
                    model: "demo".into(),
                    workspace: workspace.into(),
                })
                .await
                .unwrap();
            let task = client
                .command(Command::CreateTask {
                    title: format!("local-soak-{index}"),
                    acceptance: "不重放并清理".into(),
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
            tasks.push(task);
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            while active.get() != 4 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        Self {
            client,
            active,
            cancelled,
            release,
            tasks,
        }
    }
    pub async fn finish(self) {
        assert_eq!(self.active.get(), 4, "并发检索结束前四个真实Run仍在生成");
        let snapshot = self.client.snapshot().await.unwrap();
        let task = self.tasks[0];
        self.client
            .command(Command::Cancel {
                task,
                revision: snapshot.tasks[&task].revision,
                cascade: false,
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.cancelled.get() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        self.release.cancel();
        let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = self.client.snapshot().await.unwrap();
                if self.tasks.iter().all(|task| {
                    matches!(
                        snapshot.tasks[task].state,
                        TaskState::Cancelled | TaskState::AwaitingReview
                    )
                }) {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(snapshot.runs.len(), 4, "任何维护或检索都不能重放Run");
        assert_eq!(
            snapshot
                .runs
                .values()
                .filter(|run| run.state == RunState::Cancelled)
                .count(),
            1
        );
        assert_eq!(
            snapshot
                .runs
                .values()
                .filter(|run| run.state == RunState::Completed)
                .count(),
            3
        );
        assert_eq!(self.active.get(), 0);
        eprintln!("OPENNESS real_agents=4 runs=4 completed=3 cancelled=1 active_models=0");
    }
}
