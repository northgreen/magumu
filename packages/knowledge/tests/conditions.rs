mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;
struct NoModel;
impl MaintenanceModel for NoModel {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        panic!("外部条件不能隐含调用模型")
    }
}
struct Checker {
    calls: Rc<Cell<u32>>,
    change: Option<KnowledgeStore>,
}
impl ConditionChecker for Checker {
    fn check(
        &self,
        condition: Condition,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<ConditionObservation>> {
        Box::pin(async move {
            assert_eq!(condition.checker, "fixture");
            self.calls.set(self.calls.get() + 1);
            if let Some(store) = &self.change {
                let entry = store.list("reader")?.remove(0);
                store.update(
                    "reader",
                    entry.id,
                    entry.revision,
                    Draft {
                        kind: entry.kind,
                        content: "new revision".into(),
                        sources: entry.sources,
                    },
                )?;
            }
            Ok(ConditionObservation {
                evidence: None,
                next_check_ms: 1000,
            })
        })
    }
}
fn runner(
    store: KnowledgeStore,
    calls: Rc<Cell<u32>>,
    change: Option<KnowledgeStore>,
) -> MaintenanceRunner {
    MaintenanceRunner::new(
        store,
        "reader".into(),
        "fixture".into(),
        Rc::new(NoModel),
        Some(Rc::new(Checker { calls, change })),
        Rc::new(TestClock(Cell::new(100))),
        config(),
    )
    .unwrap()
}
fn note() -> Draft {
    Draft {
        kind: EntryKind::Note {
            session: None,
            condition: Some(r#"{"checker":"fixture","arguments":{}}"#.into()),
        },
        content: "observe release".into(),
        sources: vec![source()],
    }
}
#[tokio::test]
async fn next_check_survives_restart_and_condition_revision_invalidates_old_schedule()
 {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("db");
    let (store, _) = store(&path);
    let entry = store.write("reader", note()).unwrap();
    let calls = Rc::new(Cell::new(0));
    runner(store.clone(), calls.clone(), None)
        .run(JobKind::EvaluateNotes, None)
        .await
        .unwrap();
    assert_eq!(calls.get(), 1);
    let restarted = KnowledgeStore::open(
        &path,
        project(),
        Rc::new(Authority(Cell::new(true))),
    )
    .unwrap();
    runner(restarted.clone(), calls.clone(), None)
        .run(JobKind::EvaluateNotes, None)
        .await
        .unwrap();
    assert_eq!(calls.get(), 1, "持久next_check阻止重复外部调用");
    restarted
        .update("reader", entry.id, entry.revision, note())
        .unwrap();
    runner(restarted, calls.clone(), None)
        .run(JobKind::EvaluateNotes, None)
        .await
        .unwrap();
    assert_eq!(calls.get(), 2, "旧条件revision不能抑制新条件");
}
#[tokio::test]
async fn condition_update_during_external_check_rejects_old_publication() {
    let root = tempfile::tempdir().unwrap();
    let (store, _) = store(&root.path().join("db"));
    let entry = store.write("reader", note()).unwrap();
    let calls = Rc::new(Cell::new(0));
    let error = runner(store.clone(), calls, Some(store.clone()))
        .run(JobKind::EvaluateNotes, None)
        .await
        .unwrap_err();
    assert_eq!(error, Error::Conflict);
    let current = store.get("reader", entry.id).unwrap();
    assert_eq!(current.revision, entry.revision + 1);
    assert_eq!(current.state, EntryState::Pending);
    assert!(
        store
            .condition_due(current.id, current.revision, 100)
            .unwrap()
    );
}
