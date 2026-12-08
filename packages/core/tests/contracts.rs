//! 非法声明与访问的结构化错误，以及目标变化时逐步骤停止和局部进展
mod support;
use composition_core::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use support::*;
use tokio::sync::Notify;

#[tokio::test]
async fn invalid_interfaces_and_undeclared_provisions_are_explicit_and_atomic()
{
    let rt = Runtime::new();
    const BYTE: Key<u8> = Key::new("typed");
    const TEXT: Key<String> = Key::new("typed");
    rt.insert(
        component("reader", ComponentSpec::new().inject(BYTE), |_| async {
            Ok(())
        }),
        View::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        rt.insert(
            component("wrong", ComponentSpec::new().provide(TEXT), |_| async {
                Ok(())
            }),
            View::default()
        )
        .await,
        Err(Error::TypeMismatch("typed"))
    );
    rt.insert(
        component(
            "right",
            ComponentSpec::new().provide(BYTE),
            |ctx| async move { ctx.provide(BYTE, 1).await },
        ),
        View::default(),
    )
    .await
    .unwrap();
    let invalid = rt
        .insert(
            component("undeclared", ComponentSpec::new(), |ctx| async move {
                ctx.provide(KEY, Registry::default()).await
            }),
            View::default(),
        )
        .await
        .unwrap();
    let s = settled(&rt).await;
    assert_eq!(
        s.get(invalid).unwrap().error.as_deref(),
        Some(&Error::UndeclaredProvision("test.registry"))
    );
    rt.shutdown().await.unwrap();
    assert!(matches!(rt.status().await, Err(Error::RuntimeClosed)));
}

struct Steps {
    phase: usize,
    started: Arc<Notify>,
    release: Arc<Notify>,
    undos: Arc<AtomicUsize>,
    second: Arc<AtomicUsize>,
}
impl Activation for Steps {
    fn next(&mut self, ctx: Context) -> BoxFuture<'_, Result<Step>> {
        let phase = self.phase;
        self.phase += 1;
        let (s, r, u, n) = (
            self.started.clone(),
            self.release.clone(),
            self.undos.clone(),
            self.second.clone(),
        );
        Box::pin(async move {
            if phase > 0 {
                n.fetch_add(1, Ordering::SeqCst);
                return Ok(Step::done());
            }
            ctx.effect("first", move || async move {
                s.notify_one();
                r.notified().await;
                Ok(Effect::new(
                    (),
                    Undo::new(move |_| async move {
                        u.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }),
                ))
            })
            .await?;
            Ok(Step::Continue(Undo::noop()))
        })
    }
}
#[tokio::test]
async fn stale_target_stops_iterator_at_next_boundary() {
    let rt = Runtime::new();
    let s = Arc::new(Notify::new());
    let r = Arc::new(Notify::new());
    let u = Arc::new(AtomicUsize::new(0));
    let n = Arc::new(AtomicUsize::new(0));
    let (s1, r1, u1, n1) = (s.clone(), r.clone(), u.clone(), n.clone());
    let id = rt
        .insert(
            Component::new("steps", ComponentSpec::new(), move || Steps {
                phase: 0,
                started: s1.clone(),
                release: r1.clone(),
                undos: u1.clone(),
                second: n1.clone(),
            }),
            View::default(),
        )
        .await
        .unwrap();
    s.notified().await;
    rt.retire(id).await.unwrap();
    r.notify_one();
    settled(&rt).await;
    assert_eq!(u.load(Ordering::SeqCst), 1);
    assert_eq!(n.load(Ordering::SeqCst), 0);
    rt.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unrelated_fibers_make_progress_while_another_step_waits() {
    let rt = Runtime::new();
    let a = Arc::new(Notify::new());
    let b = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (a1, r1) = (a.clone(), release.clone());
    rt.insert(
        component("blocked", ComponentSpec::new(), move |_| {
            let (a, r) = (a1.clone(), r1.clone());
            async move {
                a.notify_one();
                r.notified().await;
                Ok(())
            }
        }),
        View::default(),
    )
    .await
    .unwrap();
    a.notified().await;
    let b1 = b.clone();
    let other = rt
        .insert(
            component("independent", ComponentSpec::new(), move |_| {
                let b = b1.clone();
                async move {
                    b.notify_one();
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    b.notified().await;
    // The observable start of b proves it was not queued behind a's Future.
    assert!(rt.status().await.unwrap().get(other).is_some());
    release.notify_one();
    settled(&rt).await;
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn nested_revision_keeps_parent_ownership_and_removes_old_subtree() {
    let rt = Runtime::new();
    let slot = Arc::new(Mutex::new(None));
    let shared = slot.clone();
    let parent = rt
        .insert(
            component("parent", ComponentSpec::new(), move |ctx| {
                let slot = shared.clone();
                async move {
                    let child = ctx
                        .spawn(
                            component(
                                "child",
                                ComponentSpec::new(),
                                |ctx| async move {
                                    ctx.spawn(
                                        component(
                                            "grandchild",
                                            ComponentSpec::new(),
                                            |_| async { Ok(()) },
                                        ),
                                        ctx.view(),
                                    )
                                    .await?;
                                    Ok(())
                                },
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
    let child = slot.lock().unwrap().unwrap();
    let next = rt
        .revise(
            child,
            component("revised", ComponentSpec::new(), |_| async { Ok(()) }),
            View::default(),
        )
        .await
        .unwrap();
    let s = settled(&rt).await;
    assert!(s.get(child).is_none());
    assert!(s.fibers.iter().all(|f| f.name != "grandchild"));
    assert_eq!(s.get(next).unwrap().parent, Some(parent));
    rt.retire(parent).await.unwrap();
    let s = settled(&rt).await;
    assert!(s.get(next).unwrap().retired);
    assert!(s.fibers.iter().all(|f| f.state == FiberState::Inactive));
    rt.remove_tree(parent).await.unwrap();
    assert!(rt.status().await.unwrap().fibers.is_empty());
    rt.shutdown().await.unwrap();
}
