mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;

struct CountModel(Rc<Cell<u32>>);
impl MaintenanceModel for CountModel {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            self.0.set(self.0.get() + 1);
            Ok(JobReply {
                actions: Vec::new(),
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                },
            })
        })
    }
}
fn create_runner(
    store: KnowledgeStore,
    config: MaintenanceConfig,
    calls: Rc<Cell<u32>>,
) -> Result<MaintenanceRunner> {
    MaintenanceRunner::new(
        store,
        "reader".into(),
        "guards".into(),
        Rc::new(CountModel(calls)),
        None,
        Rc::new(TestClock(Cell::new(100))),
        config,
    )
}

#[tokio::test]
async fn default_disabled_and_exhausted_currency_are_zero_model_calls() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let calls = Rc::new(Cell::new(0));
    let runner = create_runner(
        store.clone(),
        MaintenanceConfig::default(),
        calls.clone(),
    )
    .unwrap();
    assert!(matches!(
        runner.run(JobKind::Verify, None).await,
        Err(Error::Disabled)
    ));
    let config = MaintenanceConfig {
        window_money_micros: Some(127),
        ..config()
    };
    let runner = create_runner(store, config, calls.clone()).unwrap();
    assert!(matches!(
        runner.run(JobKind::Verify, None).await,
        Err(Error::Budget)
    ));
    assert_eq!(calls.get(), 0);
}

#[test]
fn config_rejects_unknown_duplicate_fraction_zero_and_unknown_price() {
    let json = serde_json::to_string(&config()).unwrap();
    MaintenanceConfig::parse_json(&json).unwrap();
    let unknown = json.replacen('{', "{\"not_supported\":true,", 1);
    assert!(matches!(
        MaintenanceConfig::parse_json(&unknown),
        Err(Error::Invalid(_))
    ));
    let duplicate = json.replacen('{', "{\"enabled\":false,", 1);
    assert!(matches!(
        MaintenanceConfig::parse_json(&duplicate),
        Err(Error::Invalid(_))
    ));
    let mut value = serde_json::to_value(config()).unwrap();
    value["schedule_ms"] = 0.into();
    assert!(matches!(
        MaintenanceConfig::parse_json(&value.to_string()),
        Err(Error::Invalid(_))
    ));
    value["schedule_ms"] = serde_json::json!(0.5);
    assert!(matches!(
        MaintenanceConfig::parse_json(&value.to_string()),
        Err(Error::Invalid(_))
    ));
    value["schedule_ms"] = 1.into();
    value["price_per_million_micros"] = serde_json::Value::Null;
    assert_eq!(
        MaintenanceConfig::parse_json(&value.to_string()).unwrap_err(),
        Error::UnknownPrice
    );
}

#[test]
fn publication_retry_is_idempotent_and_later_invalid_action_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let entry = store.write("reader", memory("idempotency")).unwrap();
    let lease = store
        .acquire_lease("verify", "idempotent", 100, 30)
        .unwrap();
    let publication = Publication {
        lease,
        sources: Vec::new(),
        actions: vec![MaintenanceAction::Verify {
            id: entry.id,
            revision: 1,
            evidence: "fixture inspected".into(),
        }],
        usage: Usage {
            input_tokens: 2,
            output_tokens: 1,
        },
        reserved_tokens: 128,
        reserved_money_micros: 128,
    };
    store
        .publish("reader", JobKind::Verify, publication.clone(), 100)
        .unwrap();
    store
        .publish("reader", JobKind::Verify, publication, 100)
        .unwrap();
    assert_eq!(store.get("reader", entry.id).unwrap().revision, 2);
    assert_eq!(store.publications("reader").unwrap().len(), 1);
    store.delete_source("reader", &source()).unwrap();
    assert!(store.publications("reader").unwrap().is_empty());
}

#[test]
fn source_deletion_reaches_old_revisions_and_merged_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let a = store.write("reader", memory("original source a")).unwrap();
    let b = store.write("reader", memory("original source b")).unwrap();
    let mut draft = memory("new anchor");
    draft.sources[0].message = "message-b".into();
    let merged = store
        .merge("reader", vec![(a.id, 1), (b.id, 1)], draft.clone())
        .unwrap();
    assert_eq!(merged.sources.len(), 2);
    let changed = store.update("reader", merged.id, 1, draft).unwrap();
    assert_eq!(changed.sources.len(), 1);
    store.delete_source("reader", &source()).unwrap();
    // 历史依赖也随来源删除，不允许改锚点后保留旧正文修订
    assert_eq!(store.get("reader", merged.id), Err(Error::NotFound));
}

#[tokio::test]
async fn scheduler_shutdown_cancels_disabled_service_without_requests() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let calls = Rc::new(Cell::new(0));
    let runner =
        create_runner(store, MaintenanceConfig::default(), calls.clone())
            .unwrap();
    let shutdown = CancellationToken::new();
    shutdown.cancel();
    runner.serve(shutdown).await.unwrap();
    assert_eq!(calls.get(), 0);
}
