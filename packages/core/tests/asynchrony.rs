//! 用通知和通道冻结真实获取/清理边界，验证取消不丢回执及故障钉住提供者
//! 不根据时间推断清理完成，超时只限制对外观察
mod support;
use composition_core::*;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::*;
use tokio::sync::Notify;

#[tokio::test]
async fn retiring_inflight_acquisition_lands_and_reverts_exactly_once() {
    let rt = Runtime::new();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let resources = Arc::new(AtomicUsize::new(0));
    let undos = Arc::new(AtomicUsize::new(0));
    let (s, r, n, u) = (
        started.clone(),
        release.clone(),
        resources.clone(),
        undos.clone(),
    );
    let id = rt
        .insert(
            component("inertial", ComponentSpec::new(), move |ctx| {
                let (s, r, n, u) = (s.clone(), r.clone(), n.clone(), u.clone());
                async move {
                    ctx.effect("blocked acquisition", move || async move {
                        n.fetch_add(1, Ordering::SeqCst);
                        s.notify_one();
                        r.notified().await;
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                n.fetch_sub(1, Ordering::SeqCst);
                                u.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            }),
                        ))
                    })
                    .await
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    started.notified().await;
    rt.retire(id).await.unwrap();
    let error = rt
        .settle_timeout(Duration::from_millis(10))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::TransitionStalled(_)));
    assert_eq!(resources.load(Ordering::SeqCst), 1);
    let rt2 = rt.clone();
    let second = tokio::spawn(async move {
        rt2.retire(id).await.unwrap();
        rt2.settle().await
    });
    release.notify_one();
    settled(&rt).await;
    second.await.unwrap().unwrap();
    assert_eq!(resources.load(Ordering::SeqCst), 0);
    assert_eq!(undos.load(Ordering::SeqCst), 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_waiter_does_not_cancel_cleanup() {
    let rt = Runtime::new();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let count = Arc::new(AtomicUsize::new(0));
    let (s, r, n) = (entered.clone(), release.clone(), count.clone());
    let id = rt
        .insert(
            component("cleanup", ComponentSpec::new(), move |ctx| {
                let (s, r, n) = (s.clone(), r.clone(), n.clone());
                async move {
                    ctx.effect("resource", move || async move {
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                s.notify_one();
                                r.notified().await;
                                n.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            }),
                        ))
                    })
                    .await
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    rt.retire(id).await.unwrap();
    entered.notified().await;
    let clone = rt.clone();
    let waiter = tokio::spawn(async move { clone.settle().await });
    waiter.abort();
    release.notify_one();
    settled(&rt).await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn cleanup_failure_pins_provider_and_preserves_earlier_receipts() {
    let rt = Runtime::new();
    let registry = Registry::default();
    let p = rt
        .insert(provider("p", registry.clone()), View::default())
        .await
        .unwrap();
    let old = Arc::new(AtomicUsize::new(0));
    let clone = old.clone();
    let c = rt
        .insert(
            component("fault", ComponentSpec::new().inject(KEY), move |ctx| {
                let old = clone.clone();
                async move {
                    ctx.effect("earlier", move || async move {
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                old.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            }),
                        ))
                    })
                    .await?;
                    ctx.effect("fails", || async {
                        Ok(Effect::new(
                            (),
                            Undo::new(|_| async {
                                Err(Error::CleanupFailed("expected".into()))
                            }),
                        ))
                    })
                    .await
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    rt.retire(p).await.unwrap();
    let result = rt.settle_timeout(Duration::from_secs(3)).await;
    let Err(Error::Faulted(s)) = result else {
        panic!("expected fault: {result:?}")
    };
    assert_eq!(s.get(c).unwrap().state, FiberState::Faulted);
    assert!(
        s.get(c)
            .unwrap()
            .failed_effect
            .as_ref()
            .unwrap()
            .contains("fails")
    );
    assert_eq!(s.get(c).unwrap().pending_effects, 1);
    assert_eq!(s.get(p).unwrap().state, FiberState::Unloading);
    assert_eq!(old.load(Ordering::SeqCst), 0);
    assert!(registry.alive.load(Ordering::SeqCst));
    assert!(matches!(rt.shutdown().await, Err(Error::Faulted(_))));
}

#[tokio::test]
async fn panic_rolls_back_known_effects_without_stopping_siblings() {
    let rt = Runtime::new();
    let count = Arc::new(AtomicUsize::new(0));
    let clone = count.clone();
    let id = rt
        .insert(
            component("panic", ComponentSpec::new(), move |ctx| {
                let count = clone.clone();
                async move {
                    ctx.effect("known", move || async move {
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                count.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            }),
                        ))
                    })
                    .await?;
                    panic!("expected panic");
                    #[allow(unreachable_code)]
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    let other = rt
        .insert(
            component("sibling", ComponentSpec::new(), |_| async { Ok(()) }),
            View::default(),
        )
        .await
        .unwrap();
    let s = settled(&rt).await;
    assert_eq!(s.get(id).unwrap().state, FiberState::Failed);
    assert!(matches!(
        s.get(id).unwrap().error.as_deref(),
        Some(Error::TaskPanicked(_))
    ));
    assert_eq!(s.get(other).unwrap().state, FiberState::Active);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn old_context_rejects_access_after_retirement() {
    let rt = Runtime::new();
    let slot = Arc::new(Mutex::new(None));
    let saved = slot.clone();
    let id = rt
        .insert(
            component("save", ComponentSpec::new(), move |ctx| {
                let slot = saved.clone();
                async move {
                    *slot.lock().unwrap() = Some(ctx);
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let ctx = slot.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctx.call(KEY, Count).await,
        Err(Error::UndeclaredAccess("test.registry"))
    );
    rt.retire(id).await.unwrap();
    settled(&rt).await;
    assert_eq!(ctx.call(KEY, Count).await, Err(Error::StaleActivation));
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_acquisition_caller_cannot_lose_the_inverse() {
    let rt = Runtime::new();
    let saved = Arc::new(Mutex::new(None));
    let slot = saved.clone();
    let id = rt
        .insert(
            component("save", ComponentSpec::new(), move |ctx| {
                let slot = slot.clone();
                async move {
                    *slot.lock().unwrap() = Some(ctx);
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let ctx = saved.lock().unwrap().clone().unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let count = Arc::new(AtomicUsize::new(0));
    let (s, r, n) = (entered.clone(), release.clone(), count.clone());
    let caller = tokio::spawn(async move {
        ctx.effect("cancelled waiter", move || async move {
            n.fetch_add(1, Ordering::SeqCst);
            s.notify_one();
            r.notified().await;
            Ok(Effect::new(
                (),
                Undo::new(move |_| async move {
                    n.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }),
            ))
        })
        .await
    });
    entered.notified().await;
    caller.abort();
    rt.retire(id).await.unwrap();
    release.notify_one();
    settled(&rt).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn owned_background_task_is_joined_before_retirement_completes() {
    let rt = Runtime::new();
    let tasks = Arc::new(AtomicUsize::new(0));
    let shared = tasks.clone();
    let id = rt
        .insert(
            component("task owner", ComponentSpec::new(), move |ctx| {
                let tasks = shared.clone();
                async move {
                    ctx.effect("background task", move || async move {
                        let ready = Arc::new(Notify::new());
                        let stop = Arc::new(Notify::new());
                        let (started, shutdown) = (ready.clone(), stop.clone());
                        let task = tokio::spawn(async move {
                            tasks.fetch_add(1, Ordering::SeqCst);
                            started.notify_one();
                            shutdown.notified().await;
                            tasks.fetch_sub(1, Ordering::SeqCst);
                        });
                        ready.notified().await;
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                stop.notify_one();
                                task.await.map_err(|error| {
                                    Error::CleanupFailed(error.to_string())
                                })
                            }),
                        ))
                    })
                    .await
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    assert_eq!(tasks.load(Ordering::SeqCst), 1);
    rt.retire(id).await.unwrap();
    settled(&rt).await;
    assert_eq!(tasks.load(Ordering::SeqCst), 0);
    rt.shutdown().await.unwrap();
}
