mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};
use tokio_util::sync::CancellationToken;

struct ScriptModel {
    calls: Cell<usize>,
    replies: RefCell<VecDeque<Vec<MaintenanceAction>>>,
}
impl ScriptModel {
    fn new(replies: Vec<Vec<MaintenanceAction>>) -> Rc<Self> {
        Rc::new(Self {
            calls: Cell::new(0),
            replies: RefCell::new(replies.into()),
        })
    }
}
impl MaintenanceModel for ScriptModel {
    fn generate(
        &self,
        request: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            self.calls.set(self.calls.get() + 1);
            assert!(request.tool_allowlist.is_empty());
            assert_eq!(request.model, "script-only");
            Ok(JobReply {
                actions: self
                    .replies
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or_default(),
                usage: Usage {
                    input_tokens: 12,
                    output_tokens: 3,
                },
            })
        })
    }
}
struct ExternalChecker;
impl ConditionChecker for ExternalChecker {
    fn check(
        &self,
        condition: Condition,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>> {
        Box::pin(async move {
            assert_eq!(condition.checker, "release");
            Ok(ConditionObservation {
                evidence: Some(
                    "local fixture release manifest verified".into(),
                ),
                next_check_ms: 200,
            })
        })
    }
}
fn runner(
    store: KnowledgeStore,
    model: Rc<dyn MaintenanceModel>,
    config: MaintenanceConfig,
) -> MaintenanceRunner {
    MaintenanceRunner::new(
        store,
        "reader".into(),
        "holder-a".into(),
        model,
        Some(Rc::new(ExternalChecker)),
        Rc::new(TestClock(Cell::new(100))),
        config,
    )
    .unwrap()
}

#[tokio::test]
async fn disabled_means_zero_requests_and_unknown_money_price_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let model = ScriptModel::new(vec![]);
    let worker = runner(
        store.clone(),
        model.clone(),
        MaintenanceConfig {
            enabled: false,
            ..config()
        },
    );
    assert!(matches!(
        worker.run(JobKind::Verify, None).await,
        Err(Error::Disabled)
    ));
    assert_eq!(model.calls.get(), 0);
    let invalid = MaintenanceConfig {
        price_per_million_micros: None,
        ..config()
    };
    assert!(matches!(
        MaintenanceRunner::new(
            store,
            "reader".into(),
            "holder".into(),
            model,
            None,
            Rc::new(TestClock(Cell::new(100))),
            invalid,
        ),
        Err(Error::UnknownPrice)
    ));
}

#[tokio::test]
async fn script_model_verifies_deduplicates_extracts_primer_and_surfaces_note()
{
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let a = store.write("reader", memory("SQLite事务存储")).unwrap();
    let b = store.write("reader", memory("SQLite事务存储重复")).unwrap();
    let note = store
        .write(
            "reader",
            Draft {
                kind: EntryKind::Note {
                    session: None,
                    condition: Some(
                        r#"{"checker":"release","arguments":{}}"#.into(),
                    ),
                },
                content: "检查发布".into(),
                sources: vec![source()],
            },
        )
        .unwrap();
    let primer = Draft {
        kind: EntryKind::Primer {
            question: "如何存储?".into(),
        },
        content: "通过SQLite事务存储".into(),
        sources: vec![source()],
    };
    let model = ScriptModel::new(vec![
        vec![MaintenanceAction::Verify {
            id: a.id,
            revision: 1,
            evidence: "本地测试已校验".into(),
        }],
        vec![MaintenanceAction::Deduplicate {
            originals: vec![(a.id, 2), (b.id, 1)],
            draft: memory("SQLite已去重"),
        }],
        vec![MaintenanceAction::Primer(primer)],
    ]);
    let worker = runner(store.clone(), model.clone(), config());
    let publications = worker.run_due().await.unwrap();
    assert_eq!(publications.len(), 4);
    assert_eq!(model.calls.get(), 3); // 外部条件只走受限checker，不请求模型
    assert_eq!(
        store.get("reader", note.id).unwrap().state,
        EntryState::Ready
    );
    assert!(matches!(
        store.get("reader", a.id).unwrap().state,
        EntryState::Superseded(_)
    ));
    assert_eq!(
        store
            .search("reader", query("去重"), None, None)
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .list("reader")
            .unwrap()
            .iter()
            .any(|entry| matches!(entry.kind, EntryKind::Primer { .. }))
    );
    assert!(worker.run_due().await.unwrap().is_empty());
    assert_eq!(store.publications("reader").unwrap().len(), 4);
}

#[tokio::test]
async fn budgets_reject_before_model_request_and_reservations_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (store, _) = store(&path);
    let model = ScriptModel::new(vec![]);
    let limits = MaintenanceConfig {
        window_tokens: 128,
        ..config()
    };
    let worker = runner(store.clone(), model.clone(), limits.clone());
    worker.run(JobKind::Verify, None).await.unwrap();
    assert!(matches!(
        worker.run(JobKind::Verify, None).await,
        Err(Error::Budget)
    ));
    assert_eq!(model.calls.get(), 1);
    drop(worker);
    drop(store);
    let (store, _) = common::store(&path);
    let worker = runner(store, model.clone(), limits);
    assert!(matches!(
        worker.run(JobKind::Verify, None).await,
        Err(Error::Budget)
    ));
    assert_eq!(model.calls.get(), 1);
}

#[tokio::test]
async fn foreign_job_actions_rollback_all_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let a = store.write("reader", memory("before")).unwrap();
    let model = ScriptModel::new(vec![vec![
        MaintenanceAction::Verify {
            id: a.id,
            revision: 1,
            evidence: "verified".into(),
        },
        MaintenanceAction::Surface {
            id: a.id,
            revision: 2,
            evidence: "forged".into(),
        },
    ]]);
    let worker = runner(store.clone(), model, config());
    assert!(matches!(
        worker.run(JobKind::Verify, None).await,
        Err(Error::Denied)
    ));
    assert_eq!(store.get("reader", a.id).unwrap().revision, 1);
    assert!(store.publications("reader").unwrap().is_empty());
}

struct DropMarker(Rc<Cell<bool>>);
impl Drop for DropMarker {
    fn drop(&mut self) {
        self.0.set(true);
    }
}
struct BlockingModel {
    started: Rc<Cell<bool>>,
    dropped: Rc<Cell<bool>>,
}
impl MaintenanceModel for BlockingModel {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            let _drop = DropMarker(self.dropped.clone());
            self.started.set(true);
            std::future::pending().await
        })
    }
}
#[tokio::test]
async fn disabling_cancels_actual_inflight_future_and_releases_lease() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let started = Rc::new(Cell::new(false));
    let dropped = Rc::new(Cell::new(false));
    let model = Rc::new(BlockingModel {
        started: started.clone(),
        dropped: dropped.clone(),
    });
    let worker = runner(store.clone(), model, config());
    let future = worker.run(JobKind::Verify, None);
    tokio::pin!(future);
    tokio::select! {
        _ = &mut future => panic!("blocked model completed"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(2)) => {}
    }
    assert!(started.get());
    worker.set_enabled(false);
    assert!(matches!(future.await, Err(Error::Cancelled)));
    assert!(dropped.get());
    assert!(store.publications("reader").unwrap().is_empty());
    store
        .acquire_lease("verify", "magumu-holder", 100, 30)
        .unwrap();
}

#[tokio::test]
async fn historian_publication_preserves_source_anchors_and_projection_operations()
 {
    let dir = tempfile::tempdir().unwrap();
    let (store, authority) = store(&dir.path().join("db"));
    let prefix = ClosedPrefix {
        session: "session-a".into(),
        revision: 4,
        sources: vec![source()],
        text: "合成闭合原文".into(),
        projection_operations: vec!["operation-stable-1".into()],
    };
    let compartments = (1..=4)
        .map(|level| Compartment {
            level,
            summary: format!("第{level}层摘要"),
            sources: vec![source()],
        })
        .collect();
    let model = ScriptModel::new(vec![vec![MaintenanceAction::History {
        prefix: prefix.clone(),
        compartments,
    }]]);
    let worker = runner(store.clone(), model, config());
    worker.run(JobKind::Historian, Some(prefix)).await.unwrap();
    let publications = store.publications("reader").unwrap();
    let MaintenanceAction::History {
        prefix,
        compartments,
    } = &publications[0].actions[0]
    else {
        panic!()
    };
    assert_eq!(prefix.projection_operations, vec!["operation-stable-1"]);
    assert_eq!(compartments.len(), 4);
    authority.0.set(false);
    assert!(store.publications("reader").unwrap().is_empty());
}

#[tokio::test]
async fn changed_historian_prefix_is_not_published() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let prefix = ClosedPrefix {
        session: "session-a".into(),
        revision: 1,
        sources: vec![source()],
        text: "closed".into(),
        projection_operations: vec!["drop-1".into()],
    };
    let mut forged = prefix.clone();
    forged.revision = 2;
    let model = ScriptModel::new(vec![vec![MaintenanceAction::History {
        prefix: forged,
        compartments: vec![Compartment {
            level: 1,
            summary: "summary".into(),
            sources: vec![source()],
        }],
    }]]);
    let worker = runner(store.clone(), model, config());
    assert!(matches!(
        worker.run(JobKind::Historian, Some(prefix)).await,
        Err(Error::Conflict)
    ));
    assert!(store.publications("reader").unwrap().is_empty());
}

#[tokio::test]
async fn empty_historian_reply_cannot_publish_or_advance_operations() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let prefix = ClosedPrefix {
        session: "session-a".into(),
        revision: 1,
        sources: vec![source()],
        text: "closed original".into(),
        projection_operations: vec!["drop-1".into()],
    };
    let model = ScriptModel::new(vec![Vec::new()]);
    let worker = runner(store.clone(), model.clone(), config());
    assert!(matches!(
        worker.run(JobKind::Historian, Some(prefix)).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(model.calls.get(), 1);
    assert!(store.publications("reader").unwrap().is_empty());
}
