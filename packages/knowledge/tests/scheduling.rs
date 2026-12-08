mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tokio_util::sync::CancellationToken;

struct FailingModel {
    error: Error,
    calls: RefCell<Vec<JobKind>>,
}
impl MaintenanceModel for FailingModel {
    fn generate(
        &self,
        request: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            self.calls.borrow_mut().push(request.kind);
            Err(self.error.clone())
        })
    }
}
struct ReadyChecker(Rc<Cell<usize>>);
impl ConditionChecker for ReadyChecker {
    fn check(
        &self,
        _: Condition,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>> {
        Box::pin(async move {
            self.0.set(self.0.get() + 1);
            Ok(ConditionObservation {
                evidence: Some("实际受限外部信号已成立".into()),
                next_check_ms: 200,
            })
        })
    }
}
fn note(store: &KnowledgeStore) -> Entry {
    // 公平调度测试需要真实付费输入，空库另有零请求回归。
    for index in 0..2 {
        store
            .write("reader", memory(&format!("付费调度输入 {index}")))
            .unwrap();
    }
    store
        .write(
            "reader",
            Draft {
                kind: EntryKind::Note {
                    session: None,
                    condition: Some(
                        r#"{"checker":"fixture","arguments":{}}"#.into(),
                    ),
                },
                content: "观察外部条件".into(),
                sources: vec![source()],
            },
        )
        .unwrap()
}
fn runner(
    store: KnowledgeStore,
    model: Rc<dyn MaintenanceModel>,
    checks: Rc<Cell<usize>>,
    config: MaintenanceConfig,
) -> MaintenanceRunner {
    MaintenanceRunner::new(
        store,
        "reader".into(),
        "scheduling".into(),
        model,
        Some(Rc::new(ReadyChecker(checks))),
        Rc::new(TestClock(Cell::new(100))),
        config,
    )
    .unwrap()
}

#[tokio::test]
async fn paid_failures_do_not_starve_free_ready_publication_or_other_jobs() {
    for error in [
        Error::Timeout {
            operation: "model".into(),
            millis: 5,
        },
        Error::Model("协议失败".into()),
        Error::Budget,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = store(&dir.path().join("db"));
        let note = note(&store);
        let checks = Rc::new(Cell::new(0));
        let model = Rc::new(FailingModel {
            error: error.clone(),
            calls: RefCell::new(Vec::new()),
        });
        let worker =
            runner(store.clone(), model.clone(), checks.clone(), config());

        assert_eq!(worker.run_due().await.unwrap_err(), error);

        assert_eq!(checks.get(), 1);
        assert_eq!(
            store.get("reader", note.id).unwrap().state,
            EntryState::Ready
        );
        assert_eq!(
            *model.calls.borrow(),
            vec![
                JobKind::Verify,
                JobKind::Deduplicate,
                JobKind::ExtractPrimer,
            ]
        );
        let statuses = worker.job_statuses();
        for status in &statuses[..3] {
            assert_eq!(status.last_error, Some(error.clone()));
        }
        assert_eq!(statuses[3].last_error, None);
        let publications = store.publications("reader").unwrap();
        assert_eq!(publications.len(), 1);
        assert_eq!(publications[0].lease.job, "notes");
        assert_eq!(publications[0].reserved_tokens, 0);
        assert_eq!(publications[0].reserved_money_micros, 0);
    }
}

#[tokio::test]
async fn exhausted_admission_still_runs_zero_reservation_checker() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let note = note(&store);
    let checks = Rc::new(Cell::new(0));
    let model = Rc::new(FailingModel {
        error: Error::Model("不应请求".into()),
        calls: RefCell::new(Vec::new()),
    });
    let limits = MaintenanceConfig {
        window_money_micros: Some(0),
        ..config()
    };
    let worker = runner(store.clone(), model.clone(), checks.clone(), limits);

    assert_eq!(worker.run_due().await.unwrap_err(), Error::Budget);

    assert!(model.calls.borrow().is_empty());
    assert_eq!(checks.get(), 1);
    assert_eq!(
        store.get("reader", note.id).unwrap().state,
        EntryState::Ready
    );
}

#[tokio::test]
async fn each_disabled_job_is_skipped_without_blocking_enabled_jobs() {
    for disabled in [
        JobKind::Verify,
        JobKind::Deduplicate,
        JobKind::ExtractPrimer,
        JobKind::EvaluateNotes,
        JobKind::Historian,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = store(&dir.path().join("db"));
        let note = note(&store);
        let checks = Rc::new(Cell::new(0));
        let model = Rc::new(FailingModel {
            error: Error::Model("测试失败".into()),
            calls: RefCell::new(Vec::new()),
        });
        let mut config = config();
        match disabled {
            JobKind::Verify => config.jobs.verify = false,
            JobKind::Deduplicate => config.jobs.deduplicate = false,
            JobKind::ExtractPrimer => config.jobs.extract_primer = false,
            JobKind::EvaluateNotes => config.jobs.evaluate_notes = false,
            JobKind::Historian => config.jobs.historian = false,
        }
        let worker =
            runner(store.clone(), model.clone(), checks.clone(), config);

        let _ = worker.run_due().await;
        assert_eq!(
            worker.run(disabled.clone(), None).await.unwrap_err(),
            Error::Disabled
        );

        assert!(!model.calls.borrow().contains(&disabled));
        let notes_enabled = disabled != JobKind::EvaluateNotes;
        assert_eq!(checks.get(), usize::from(notes_enabled));
        assert_eq!(
            store.get("reader", note.id).unwrap().state,
            if notes_enabled {
                EntryState::Ready
            } else {
                EntryState::Pending
            }
        );
        assert_eq!(
            model.calls.borrow().len(),
            if matches!(
                disabled,
                JobKind::Verify | JobKind::Deduplicate | JobKind::ExtractPrimer
            ) {
                2
            } else {
                3
            }
        );
    }
}

struct PendingModel;

#[tokio::test]
async fn empty_paid_jobs_do_not_reserve_budget_or_call_a_model() {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = store(&directory.path().join("db"));
    let model = Rc::new(FailingModel {
        error: Error::Model("空输入不能调用".into()),
        calls: RefCell::new(Vec::new()),
    });
    let worker = runner(
        store.clone(),
        model.clone(),
        Rc::new(Cell::new(0)),
        config(),
    );
    assert!(worker.run_paid_due().await.unwrap().is_empty());
    assert!(model.calls.borrow().is_empty());
    assert!(store.publications("reader").unwrap().is_empty());
    assert_eq!(
        store
            .spending_status(config().window_ms, 100)
            .unwrap()
            .reserved_tokens,
        0
    );
}
impl MaintenanceModel for PendingModel {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(std::future::pending())
    }
}

struct TransitionChecker {
    ready: Rc<Cell<bool>>,
    checks: Rc<Cell<usize>>,
    observed: Rc<tokio::sync::Notify>,
}
impl ConditionChecker for TransitionChecker {
    fn check(
        &self,
        _: Condition,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>> {
        Box::pin(async move {
            self.checks.set(self.checks.get() + 1);
            self.observed.notify_one();
            Ok(ConditionObservation {
                evidence: self.ready.get().then(|| "外部条件随后成立".into()),
                next_check_ms: SystemClock.now_ms() + 10,
            })
        })
    }
}

#[tokio::test]
async fn independent_checker_rechecks_pending_while_model_remains_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let note = note(&store);
    let checks = Rc::new(Cell::new(0));
    let ready = Rc::new(Cell::new(false));
    let observed = Rc::new(tokio::sync::Notify::new());
    let worker = MaintenanceRunner::new(
        store.clone(),
        "reader".into(),
        "independent-checker".into(),
        Rc::new(PendingModel),
        Some(Rc::new(TransitionChecker {
            ready: ready.clone(),
            checks: checks.clone(),
            observed: observed.clone(),
        })),
        Rc::new(SystemClock),
        MaintenanceConfig {
            schedule_ms: 10,
            lease_ms: 3000,
            ..config()
        },
    )
    .unwrap();
    let shutdown = CancellationToken::new();
    let exercise = async {
        observed.notified().await;
        assert_eq!(checks.get(), 1);
        assert_eq!(
            store.get("reader", note.id).unwrap().state,
            EntryState::Pending
        );
        assert!(matches!(
            store.acquire_lease(
                "verify",
                "competitor",
                SystemClock.now_ms(),
                100
            ),
            Err(Error::LeaseLost)
        ));
        // 首次Pending已持久化；不解挂模型，只改变外部条件。
        assert!(matches!(
            store.publications("reader").unwrap()[0].actions.as_slice(),
            [MaintenanceAction::ScheduleCondition { .. }]
        ));
        ready.set(true);
        observed.notified().await;
        assert_eq!(
            store.get("reader", note.id).unwrap().state,
            EntryState::Ready
        );
        // 继续驱动至少两个周期，Ready不得再次送入checker或重复发布Surface。
        loop {
            if store.publications("reader").unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(checks.get(), 2);
        let publications = store.publications("reader").unwrap();
        assert_eq!(
            publications
                .iter()
                .flat_map(|p| &p.actions)
                .filter(|a| matches!(a, MaintenanceAction::Surface { .. }))
                .count(),
            1
        );
        assert!(publications.iter().all(|p| p.lease.job == "notes"));
        shutdown.cancel();
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let (result, ()) = futures_util::future::join(
            worker.serve(shutdown.clone()),
            exercise,
        )
        .await;
        result.unwrap();
    })
    .await
    .unwrap();
    store
        .acquire_lease("verify", "next", SystemClock.now_ms(), 100)
        .unwrap();
    store
        .acquire_lease("notes", "next", SystemClock.now_ms(), 100)
        .unwrap();
}

#[tokio::test]
async fn free_checker_publishes_while_paid_model_is_still_pending() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = store(&dir.path().join("db"));
    let note = note(&store);
    let checks = Rc::new(Cell::new(0));
    let worker = runner(
        store.clone(),
        Rc::new(PendingModel),
        checks.clone(),
        config(),
    );
    let cycle = worker.run_due();
    tokio::pin!(cycle);

    tokio::select! {
        result = &mut cycle => panic!("模型应保持在途：{result:?}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {},
    }

    assert_eq!(checks.get(), 1);
    assert_eq!(
        store.get("reader", note.id).unwrap().state,
        EntryState::Ready
    );
    worker.set_enabled(false);
    assert_eq!(cycle.await.unwrap_err(), Error::Cancelled);
    store.acquire_lease("verify", "next", 100, 30).unwrap();
}

#[test]
fn job_switches_are_strict_and_notes_only_need_no_model() {
    let mut value = serde_json::to_value(config()).unwrap();
    value["jobs"]["typo"] = true.into();
    assert!(MaintenanceConfig::parse_json(&value.to_string()).is_err());
    value["jobs"].as_object_mut().unwrap().remove("typo");
    value["jobs"]["verify"] = "false".into();
    assert!(MaintenanceConfig::parse_json(&value.to_string()).is_err());
    let duplicate = serde_json::to_string(&config())
        .unwrap()
        .replace("\"verify\":true", "\"verify\":true,\"verify\":false");
    assert!(MaintenanceConfig::parse_json(&duplicate).is_err());
    let mut config = config();
    config.model.clear();
    config.jobs = MaintenanceJobs {
        verify: false,
        deduplicate: false,
        extract_primer: false,
        evaluate_notes: true,
        historian: false,
    };
    assert!(!config.needs_model());
    MaintenanceConfig::parse_json(&serde_json::to_string(&config).unwrap())
        .unwrap();
}
