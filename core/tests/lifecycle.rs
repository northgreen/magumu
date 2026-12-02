//! 服务发布、独立回收、LIFO及修订的真实生命周期验收，保留兄弟组件状态
mod support;
use composition_core::*;
use std::sync::{Arc, Mutex, atomic::Ordering};
use support::*;
use tokio::sync::Notify;

#[tokio::test]
async fn selective_unload_preserves_foreign_registration_and_provider() {
    let rt = Runtime::new();
    let registry = Registry::default();
    let a = rt
        .insert(consumer("a", "a"), View::default())
        .await
        .unwrap();
    assert_eq!(
        settled(&rt).await.get(a).unwrap().state,
        FiberState::Inactive
    );
    let p = rt
        .insert(provider("p", registry.clone()), View::default())
        .await
        .unwrap();
    let b = rt
        .insert(consumer("b", "b"), View::default())
        .await
        .unwrap();
    settled(&rt).await;
    assert_eq!(registry.entries.lock().unwrap().len(), 2);
    rt.retire(a).await.unwrap();
    rt.retire(a).await.unwrap();
    settled(&rt).await;
    assert_eq!(
        registry
            .entries
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(rt.status().await.unwrap().get(b).unwrap().epoch, 1);
    rt.retire(p).await.unwrap();
    settled(&rt).await;
    assert!(registry.entries.lock().unwrap().is_empty());
    let events = registry.trace.lock().unwrap().clone();
    assert!(
        events.iter().position(|s| s == "remove b").unwrap()
            < events.iter().position(|s| s == "provider undo").unwrap()
    );
    assert!(!registry.alive.load(Ordering::SeqCst));
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn acquisitions_revert_in_lifo_and_startup_failure_latches() {
    let rt = Runtime::new();
    let log = trace();
    let shared = log.clone();
    let id = rt
        .insert(
            component("failure", ComponentSpec::new(), move |ctx| {
                let log = shared.clone();
                async move {
                    for label in ["a", "b", "c"] {
                        let log = log.clone();
                        ctx.effect(label, move || async move {
                            record(&log, format!("add {label}"));
                            Ok(Effect::new(
                                (),
                                Undo::new(move |_| async move {
                                    record(&log, format!("undo {label}"));
                                    Ok(())
                                }),
                            ))
                        })
                        .await?;
                    }
                    Err(Error::ActivationFailed("expected".into()))
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    let s = settled(&rt).await;
    assert_eq!(s.get(id).unwrap().state, FiberState::Failed);
    assert_eq!(
        *log.lock().unwrap(),
        ["add a", "add b", "add c", "undo c", "undo b", "undo a"]
    );
    assert_eq!(settled(&rt).await.get(id).unwrap().epoch, 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn inactive_provisions_are_reserved_and_cycles_are_explained() {
    const A: Key<u8> = Key::new("a");
    const B: Key<u8> = Key::new("b");
    let rt = Runtime::new();
    let a = rt
        .insert(
            component(
                "a",
                ComponentSpec::new().inject(B).provide(A),
                |ctx| async move { ctx.provide(A, 1).await },
            ),
            View::default(),
        )
        .await
        .unwrap();
    let duplicate = rt
        .insert(
            component(
                "duplicate",
                ComponentSpec::new().provide(A),
                |_| async { Ok(()) },
            ),
            View::default(),
        )
        .await;
    assert_eq!(duplicate, Err(Error::ProviderConflict("a")));
    let b = rt
        .insert(
            component(
                "b",
                ComponentSpec::new().inject(A).provide(B),
                |ctx| async move { ctx.provide(B, 1).await },
            ),
            View::default(),
        )
        .await
        .unwrap();
    let s = settled(&rt).await;
    for id in [a, b] {
        let f = s.get(id).unwrap();
        assert_eq!(f.state, FiberState::Inactive);
        assert!(f.blockers.contains(&Blocker::DependencyCycle(vec![a, b])));
    }
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn loading_provider_does_not_publish_partial_bindings() {
    let rt = Runtime::new();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (s, r) = (started.clone(), release.clone());
    let p = rt
        .insert(
            component("p", ComponentSpec::new().provide(KEY), move |ctx| {
                let (s, r) = (s.clone(), r.clone());
                async move {
                    ctx.provide(KEY, Registry::default()).await?;
                    s.notify_one();
                    r.notified().await;
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    started.notified().await;
    let c = rt
        .insert(consumer("c", "c"), View::default())
        .await
        .unwrap();
    assert_eq!(
        rt.status().await.unwrap().get(c).unwrap().state,
        FiberState::Inactive
    );
    rt.retire(p).await.unwrap();
    release.notify_one();
    let s = settled(&rt).await;
    assert_eq!(s.get(c).unwrap().state, FiberState::Inactive);
    assert_eq!(s.get(c).unwrap().epoch, 0);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn parent_retirement_cascades_and_removal_is_children_first() {
    let rt = Runtime::new();
    let child_id = Arc::new(Mutex::new(None));
    let slot = child_id.clone();
    let parent = rt
        .insert(
            component("parent", ComponentSpec::new(), move |ctx| {
                let slot = slot.clone();
                async move {
                    let child = ctx
                        .spawn(
                            component(
                                "child",
                                ComponentSpec::new(),
                                |_| async { Ok(()) },
                            ),
                            ctx.view(),
                        )
                        .await?;
                    *slot.lock().unwrap() = Some(child);
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let child = child_id.lock().unwrap().unwrap();
    rt.retire(parent).await.unwrap();
    let s = settled(&rt).await;
    assert!(s.get(child).unwrap().retired);
    assert_eq!(rt.remove(parent).await, Err(Error::NotRemovable(parent)));
    rt.remove(child).await.unwrap();
    rt.remove(parent).await.unwrap();
    assert!(rt.status().await.unwrap().fibers.is_empty());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn revision_replaces_equal_value_and_reloads_only_dependents() {
    let rt = Runtime::new();
    let registry = Registry::default();
    let p = rt
        .insert(provider("p", registry.clone()), View::default())
        .await
        .unwrap();
    let c = rt
        .insert(consumer("c", "c"), View::default())
        .await
        .unwrap();
    let d = rt
        .insert(
            component("d", ComponentSpec::new(), |_| async { Ok(()) }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let next = rt
        .revise(p, provider("p", registry.clone()), View::default())
        .await
        .unwrap();
    let s = settled(&rt).await;
    assert_ne!(p, next);
    assert_eq!(s.get(c).unwrap().epoch, 2);
    assert_eq!(s.get(d).unwrap().epoch, 1);
    assert_eq!(s.get(c).unwrap().committed[0].1.fiber, next);
    rt.shutdown().await.unwrap();
}
