//! 缺席查询也求值实时View及声明策略；错误保留结构化类型。
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Default)]
struct DistinctPolicy;
impl Metadata for DistinctPolicy {
    fn merge(&self, _: &Self) -> Self {
        Self
    }
}

#[derive(Clone, Default)]
struct RejectMerge(Arc<AtomicBool>);
impl Metadata for RejectMerge {
    fn merge(&self, _: &Self) -> Self {
        assert!(!self.0.load(Ordering::SeqCst), "policy rejected merge");
        self.clone()
    }
}

async fn absent_context(spec: ComponentSpec, view: View) -> (Runtime, Context) {
    let rt = Runtime::new();
    let saved = Arc::new(Mutex::new(None));
    let activation = saved.clone();
    rt.insert(
        component("policy probe", spec, move |ctx| {
            let saved = activation.clone();
            async move {
                *saved.lock().unwrap() = Some(ctx);
                Ok(())
            }
        }),
        view,
    )
    .await
    .unwrap();
    settled(&rt).await;
    let ctx = saved.lock().unwrap().clone().unwrap();
    (rt, ctx)
}

#[tokio::test]
async fn absent_optional_propagates_live_view_policy_conflict() {
    let base = View::default();
    let view = base.intercept(REQUIRED, ()).unwrap();
    let (rt, ctx) =
        absent_context(ComponentSpec::new().inject_optional(REQUIRED), view)
            .await;
    assert!(
        ctx.optional_service_owner(REQUIRED.service())
            .await
            .unwrap()
            .is_none()
    );

    base.update_intercept(REQUIRED, DistinctPolicy).unwrap();
    let result = ctx.optional_service_owner(REQUIRED.service()).await;
    assert!(matches!(result, Err(Error::TypeMismatch("metadata"))));
    let legacy = ctx.service_owner(REQUIRED.service()).await;
    assert!(matches!(legacy, Err(Error::OptionalDependencyMissing(_))));
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn absent_optional_merges_declared_metadata_before_returning_none() {
    let view = View::default().intercept(REQUIRED, ()).unwrap();
    let (rt, ctx) = absent_context(
        ComponentSpec::new().inject_optional_with(REQUIRED, DistinctPolicy),
        view,
    )
    .await;
    let result = ctx.optional_service_owner(REQUIRED.service()).await;
    assert!(matches!(result, Err(Error::TypeMismatch("metadata"))));
    let call = ctx
        .call_owned::<u8, (), (), _>(REQUIRED, |_, _| {
            Box::pin(async { Ok(Effect::read(())) })
        })
        .await;
    assert!(matches!(call, Err(Error::TypeMismatch("metadata"))));
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn absent_optional_propagates_policy_merge_rejection() {
    let rejected = Arc::new(AtomicBool::new(false));
    let metadata = RejectMerge(rejected.clone());
    let base = View::default()
        .intercept(REQUIRED, metadata.clone())
        .unwrap();
    let view = base.intercept(REQUIRED, metadata).unwrap();
    let (rt, ctx) =
        absent_context(ComponentSpec::new().inject_optional(REQUIRED), view)
            .await;
    assert!(
        ctx.optional_service_owner(REQUIRED.service())
            .await
            .unwrap()
            .is_none()
    );

    rejected.store(true, Ordering::SeqCst);
    let result = ctx.optional_service_owner(REQUIRED.service()).await;
    assert!(matches!(result, Err(Error::TaskPanicked(label))
        if label == "metadata merge"));
    rejected.store(false, Ordering::SeqCst);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn optional_policy_probe_preserves_undeclared_and_stale_errors() {
    let (rt, ctx) = absent_context(
        ComponentSpec::new().inject_optional(REQUIRED),
        View::default(),
    )
    .await;
    let unknown = Key::<u8>::unique("optional.policy.undeclared");
    let undeclared = ctx.optional_service_owner(unknown.service()).await;
    assert!(matches!(undeclared, Err(Error::UndeclaredAccess(_))));
    rt.retire(ctx.identity().fiber).await.unwrap();
    settled(&rt).await;
    let stale = ctx.optional_service_owner(REQUIRED.service()).await;
    assert!(matches!(stale, Err(Error::StaleActivation)));
    rt.shutdown().await.unwrap();
}
