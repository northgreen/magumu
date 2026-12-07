use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;
struct Flood(Rc<Cell<usize>>, Rc<tokio::sync::Notify>);
impl Model for Flood {
    fn generate(
        &self,
        _: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let (count, signal) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            for _ in 0..1024 {
                events
                    .send(ModelEvent::Text("backpressure".into()))
                    .await
                    .map_err(|_| Error::Cancelled)?;
                count.set(count.get() + 1);
                if count.get() == 16 {
                    signal.notify_one();
                }
            }
            Ok(())
        })
    }
}
#[tokio::test]
async fn application_stop_unblocks_a_model_observer_under_backpressure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            let count = Rc::new(Cell::new(0));
            let signal = Rc::new(tokio::sync::Notify::new());
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "flood".into(),
                    Rc::new(Flood(count.clone(), signal.clone()))
                        as Rc<dyn Model>,
                )]),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            client.snapshot().await.unwrap();
            let model = components::model::client(application.clone(), "flood");
            let (tx, _receiver) = tokio::sync::mpsc::channel(1);
            let task = tokio::task::spawn_local(model.generate(
                ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: None,
                    messages: vec![],
                    tools: vec![],
                    output_limit: Some(100),
                },
                tx,
                CancellationToken::new(),
            ));
            tokio::time::timeout(Duration::from_secs(2), signal.notified())
                .await
                .unwrap();
            application.request_shutdown();
            assert!(
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
            tokio::time::timeout(Duration::from_secs(2), client.shutdown())
                .await
                .unwrap()
                .unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn initialization_failure_does_not_leave_an_actor_or_hold_the_journal_lock()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let mut wrong = components::model::contract("demo");
            wrong.methods.get_mut("tokens").unwrap().output =
                composition_compat::Shape::String;
            application.interfaces().declare_contract(wrong).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("startup.jsonl");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let client = start_in_application(
                application.clone(),
                AgentSettings::demo(),
                BTreeMap::from([(
                    "demo".into(),
                    Rc::new(DemoModel) as Rc<dyn Model>,
                )]),
                Tools::in_application(application.clone()),
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            assert!(matches!(
                client.snapshot().await,
                Err(Error::Configuration(_))
            ));
            tokio::time::timeout(
                Duration::from_secs(2),
                application.shutdown(),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
            let (reopened, _) = Journal::open(&path).unwrap();
            drop(reopened);
        })
        .await;
}
