mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

struct NoModel;
impl MaintenanceModel for NoModel {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async { panic!("免费checker不得调用模型") })
    }
}

struct Checker {
    calls: Rc<Cell<usize>>,
    entered: Rc<tokio::sync::Notify>,
    cancel_seen: Rc<Cell<bool>>,
}
impl ConditionChecker for Checker {
    fn check(
        &self,
        condition: Condition,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>> {
        Box::pin(async move {
            self.calls.set(self.calls.get() + 1);
            match condition.checker.as_str() {
                "unknown" => {
                    return Err(Error::Unsupported("未注册checker".into()));
                }
                "denied" => return Err(Error::Denied),
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    return Err(Error::Timeout {
                        operation: "fixture".into(),
                        millis: 2,
                    });
                }
                "lost" => return Err(Error::LeaseLost),
                "cancelled" => return Err(Error::Cancelled),
                "wait" => {
                    let _guard =
                        CancelWitness(cancel, self.cancel_seen.clone());
                    self.entered.notify_one();
                    return std::future::pending().await;
                }
                "invalid_time" => {
                    return Ok(ConditionObservation {
                        evidence: None,
                        next_check_ms: 0,
                    });
                }
                "invalid_evidence" => {
                    return Ok(ConditionObservation {
                        evidence: Some(" ".into()),
                        next_check_ms: 0,
                    });
                }
                _ => {}
            }
            Ok(ConditionObservation {
                evidence: (condition.checker != "pending")
                    .then(|| "实际条件已成立".into()),
                next_check_ms: 200,
            })
        })
    }
}
struct CancelWitness(CancellationToken, Rc<Cell<bool>>);
impl Drop for CancelWitness {
    fn drop(&mut self) {
        self.1.set(self.0.is_cancelled());
    }
}
fn checker() -> Rc<Checker> {
    Rc::new(Checker {
        calls: Rc::new(Cell::new(0)),
        entered: Rc::new(tokio::sync::Notify::new()),
        cancel_seen: Rc::new(Cell::new(false)),
    })
}
fn note(store: &KnowledgeStore, kind: &str) -> Entry {
    store
        .write(
            "reader",
            Draft {
                kind: EntryKind::Note {
                    session: None,
                    condition: Some(format!(
                        r#"{{"checker":"{kind}","arguments":{{}}}}"#
                    )),
                },
                content: format!("观察{kind}"),
                sources: vec![source()],
            },
        )
        .unwrap()
}
fn worker(
    store: KnowledgeStore,
    checker: Rc<Checker>,
    clock: Rc<TestClock>,
) -> MaintenanceRunner {
    MaintenanceRunner::new(
        store,
        "reader".into(),
        "condition-batch".into(),
        Rc::new(NoModel),
        Some(checker),
        clock,
        config(),
    )
    .unwrap()
}
fn state(store: &KnowledgeStore, note: &Entry) -> EntryState {
    store.get("reader", note.id).unwrap().state
}

#[tokio::test]
async fn more_than_two_batches_surface_across_cycles_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (store, _) = store(&path);
    let notes: Vec<_> = (0..205).map(|_| note(&store, "ready")).collect();
    let checker = checker();
    let clock = Rc::new(TestClock(Cell::new(100)));
    let runner = worker(store.clone(), checker.clone(), clock.clone());

    assert_eq!(runner.run_notes_due().await.unwrap()[0].actions.len(), 100);
    assert_eq!(checker.calls.get(), 100);
    assert!(runner.run_notes_due().await.unwrap().is_empty());
    drop(runner);
    drop(store);

    let (store, _) = common::store(&path);
    let runner = worker(store.clone(), checker.clone(), clock.clone());
    clock.0.set(120);
    assert_eq!(runner.run_notes_due().await.unwrap()[0].actions.len(), 100);
    clock.0.set(140);
    assert_eq!(runner.run_notes_due().await.unwrap()[0].actions.len(), 5);
    assert_eq!(checker.calls.get(), 205);
    assert!(
        notes
            .iter()
            .all(|note| state(&store, note) == EntryState::Ready)
    );
    let publications = store.publications("reader").unwrap();
    assert_eq!(publications.len(), 3);
    assert!(publications.iter().all(|p| {
        p.actions.len() <= 100
            && p.reserved_tokens == 0
            && p.reserved_money_micros == 0
            && p.usage.input_tokens == 0
            && p.usage.output_tokens == 0
    }));
}

#[tokio::test]
async fn bad_and_slow_conditions_preserve_neighbors_and_job_error() {
    for (kind, error) in [
        ("unknown", Error::Unsupported("未注册checker".into())),
        ("denied", Error::Denied),
        (
            "slow",
            Error::Timeout {
                operation: "fixture".into(),
                millis: 2,
            },
        ),
        (
            "invalid_time",
            Error::Invalid("condition next_check必须在未来一年内".into()),
        ),
        (
            "invalid_evidence",
            Error::Invalid("维护结果需要有界非空证据".into()),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = store(&dir.path().join("db"));
        let before = note(&store, "ready");
        let bad = note(&store, kind);
        let after = note(&store, "ready");
        let clock = Rc::new(TestClock(Cell::new(100)));
        let runner = worker(store.clone(), checker(), clock);

        let publications = runner.run_notes_due().await.unwrap();

        assert_eq!(publications[0].actions.len(), 3);
        assert_eq!(state(&store, &before), EntryState::Ready);
        assert_eq!(state(&store, &bad), EntryState::Pending);
        assert_eq!(state(&store, &after), EntryState::Ready);
        assert!(!store.condition_due(bad.id, bad.revision, 119).unwrap());
        assert!(store.condition_due(bad.id, bad.revision, 120).unwrap());
        assert_eq!(runner.job_statuses()[3].last_error, Some(error));
    }
}

#[tokio::test]
async fn persistent_failure_batch_cannot_starve_unchecked_notes_after_restart()
{
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (store, _) = store(&path);
    let failed: Vec<_> = (0..100).map(|_| note(&store, "denied")).collect();
    let ready: Vec<_> = (0..101).map(|_| note(&store, "ready")).collect();
    let clock = Rc::new(TestClock(Cell::new(100)));
    let runner = worker(store.clone(), checker(), clock.clone());
    assert_eq!(runner.run_notes_due().await.unwrap()[0].actions.len(), 100);
    assert_eq!(runner.job_statuses()[3].last_error, Some(Error::Denied));
    drop(runner);
    drop(store);

    let (store, _) = common::store(&path);
    assert!(failed.iter().all(|entry| {
        !store.condition_due(entry.id, entry.revision, 119).unwrap()
    }));
    let runner = worker(store.clone(), checker(), clock.clone());
    clock.0.set(120);
    runner.run_notes_due().await.unwrap();
    assert_eq!(runner.job_statuses()[3].last_error, None);
    clock.0.set(140);
    runner.run_notes_due().await.unwrap();
    assert!(
        ready
            .iter()
            .all(|entry| state(&store, entry) == EntryState::Ready)
    );
    assert!(
        failed
            .iter()
            .all(|entry| state(&store, entry) == EntryState::Pending)
    );
    assert_eq!(runner.job_statuses()[3].last_error, Some(Error::Denied));
}

#[tokio::test]
async fn pending_check_time_survives_restart_without_early_recheck() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (store, _) = store(&path);
    let pending = note(&store, "pending");
    let checks = checker();
    let clock = Rc::new(TestClock(Cell::new(100)));
    let runner = worker(store.clone(), checks.clone(), clock.clone());
    runner.run_notes_due().await.unwrap();
    drop(runner);
    drop(store);

    let (store, _) = common::store(&path);
    let runner = worker(store.clone(), checks.clone(), clock.clone());
    clock.0.set(180);
    assert!(runner.run_notes_due().await.unwrap()[0].actions.is_empty());
    assert_eq!(checks.calls.get(), 1);
    assert!(
        !store
            .condition_due(pending.id, pending.revision, 199)
            .unwrap()
    );
    clock.0.set(200);
    runner.run_notes_due().await.unwrap();
    assert_eq!(checks.calls.get(), 2);
    // 过期next_check被隔离为失败退避，不写入过期时间。
    assert_eq!(state(&store, &pending), EntryState::Pending);
    assert!(
        !store
            .condition_due(pending.id, pending.revision, 219)
            .unwrap()
    );
}

#[tokio::test]
async fn lease_loss_and_cancellation_abort_without_partial_publication() {
    for (kind, error) in
        [("lost", Error::LeaseLost), ("cancelled", Error::Cancelled)]
    {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = store(&dir.path().join("db"));
        let before = note(&store, "ready");
        note(&store, kind);
        let after = note(&store, "ready");
        let checks = checker();
        let runner = worker(
            store.clone(),
            checks.clone(),
            Rc::new(TestClock(Cell::new(100))),
        );
        assert_eq!(runner.run_notes_due().await.unwrap_err(), error);
        assert_eq!(checks.calls.get(), 2);
        assert_eq!(runner.job_statuses()[3].last_error, Some(error));
        assert_eq!(state(&store, &before), EntryState::Pending);
        assert_eq!(state(&store, &after), EntryState::Pending);
        assert!(store.publications("reader").unwrap().is_empty());
        store.acquire_lease("notes", "next", 100, 30).unwrap();
    }
}

#[tokio::test]
async fn disabling_in_flight_checker_cancels_work_and_releases_lease() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let before = note(&store, "ready");
    note(&store, "wait");
    let after = note(&store, "ready");
    let checks = checker();
    let runner = worker(
        store.clone(),
        checks.clone(),
        Rc::new(TestClock(Cell::new(100))),
    );
    let disable = async {
        checks.entered.notified().await;
        runner.set_enabled(false);
    };
    let (result, ()) =
        futures_util::future::join(runner.run_notes_due(), disable).await;
    assert_eq!(result.unwrap_err(), Error::Cancelled);
    assert!(checks.cancel_seen.get());
    assert_eq!(state(&store, &before), EntryState::Pending);
    assert_eq!(state(&store, &after), EntryState::Pending);
    assert!(store.publications("reader").unwrap().is_empty());
    store.acquire_lease("notes", "next", 100, 30).unwrap();
}

#[tokio::test]
async fn heartbeat_lease_theft_cancels_checker_without_releasing_new_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let before = note(&store, "ready");
    note(&store, "wait");
    let checks = checker();
    let clock = Rc::new(TestClock(Cell::new(100)));
    let runner = worker(store.clone(), checks.clone(), clock.clone());
    let steal = async {
        checks.entered.notified().await;
        clock.0.set(1000);
        store
            .acquire_lease("notes", "new-owner", 1000, 100)
            .unwrap()
    };

    let (result, lease) = tokio::time::timeout(Duration::from_secs(1), async {
        futures_util::future::join(runner.run_notes_due(), steal).await
    })
    .await
    .unwrap();

    assert_eq!(result.unwrap_err(), Error::LeaseLost);
    assert_eq!(runner.job_statuses()[3].last_error, Some(Error::LeaseLost));
    assert!(checks.cancel_seen.get());
    assert_eq!(state(&store, &before), EntryState::Pending);
    assert!(store.publications("reader").unwrap().is_empty());
    // 旧运行的显式释放和Drop不能覆盖接管者的generation。
    store.heartbeat(&lease, 1000, 100).unwrap();
    assert_eq!(
        store
            .acquire_lease("notes", "competitor", 1000, 100)
            .unwrap_err(),
        Error::LeaseLost
    );
}
