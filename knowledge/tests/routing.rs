//! 路由继承、严格边界及重试前的实时授权。
mod common;
use common::*;
use futures_util::future::LocalBoxFuture;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;

#[test]
fn empty_fallback_overrides_dreamer_and_invalid_chains_are_rejected() {
    let mut models = TaskModels::default();
    models.dreamer.model = Some("p/default".into());
    models.dreamer.thinking = Some(Thinking::Medium);
    models.dreamer.fallback = Some(vec!["p/backup".into()]);
    let checker = models.route(&JobKind::EvaluateNotes);
    assert!(checker.model.is_none());
    assert!(checker.fallback.is_none());
    assert!(checker.thinking.is_none());
    assert_eq!(
        models.route(&JobKind::Verify).candidates("").unwrap(),
        ["p/default", "p/backup"]
    );
    models.verify.fallback = Some(vec![]);
    assert_eq!(
        models.route(&JobKind::Verify).candidates("").unwrap(),
        ["p/default"]
    );
    assert!(matches!(
        models.route(&JobKind::Verify).thinking,
        Some(Thinking::Medium)
    ));
    for fallback in [
        vec!["p/default".into()],
        vec![" ".into()],
        vec!["p/backup".into(); 5],
    ] {
        models.verify.fallback = Some(fallback);
        assert!(models.route(&JobKind::Verify).candidates("").is_err());
    }
    assert!(
        serde_json::from_str::<TaskModel>(
            "{\"model\":\"p/a\",\"unexpected\":true}",
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<TaskModel>("{\"thinking\":\"extreme\"}",)
            .is_err()
    );
}

struct RevokeOnFailure {
    authority: Rc<Authority>,
    calls: Cell<usize>,
}
impl MaintenanceModel for RevokeOnFailure {
    fn generate(
        &self,
        _: JobRequest,
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, Result<JobReply>> {
        Box::pin(async move {
            self.calls.set(self.calls.get() + 1);
            self.authority.0.set(false);
            Err(Error::Model("FIRST_ERROR".into()))
        })
    }
}

#[tokio::test]
async fn revoked_sources_never_reach_fallback_model() {
    let root = tempfile::tempdir().unwrap();
    let (store, authority) = store(&root.path().join("db"));
    store.write("reader", memory("授权来源的事实")).unwrap();
    let model = Rc::new(RevokeOnFailure {
        authority,
        calls: Cell::new(0),
    });
    let mut config = config();
    config.task_models.dreamer.fallback = Some(vec!["second".into()]);
    let worker = MaintenanceRunner::new(
        store.clone(),
        "reader".into(),
        "holder".into(),
        model.clone(),
        None,
        Rc::new(TestClock(Cell::new(100))),
        config,
    )
    .unwrap();
    assert!(matches!(
        worker.run(JobKind::Verify, None).await,
        Err(Error::Denied)
    ));
    assert_eq!(model.calls.get(), 1);
    assert!(store.publications("reader").unwrap().is_empty());
}
