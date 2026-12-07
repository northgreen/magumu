//! 实际受管调用验证域隔离、元数据实时合并及继承依赖的排空顺序
mod support;
use composition_core::*;
use std::sync::{Arc, Mutex};
use support::*;

#[tokio::test]
async fn realms_are_independent_and_derived_views_do_not_mutate_parent() {
    let rt = Runtime::new();
    let base = View::default();
    let isolated = base.isolate(KEY, RealmId::new());
    let a = Registry::default();
    let b = Registry::default();
    let p = rt
        .insert(provider("shared", a.clone()), base.clone())
        .await
        .unwrap();
    rt.insert(provider("isolated", b.clone()), isolated.clone())
        .await
        .unwrap();
    rt.insert(consumer("a", "a"), base).await.unwrap();
    let c = rt.insert(consumer("b", "b"), isolated).await.unwrap();
    settled(&rt).await;
    assert_eq!(
        a.entries
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        ["a"]
    );
    assert_eq!(
        b.entries
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        ["b"]
    );
    rt.retire(p).await.unwrap();
    let s = settled(&rt).await;
    assert!(a.entries.lock().unwrap().is_empty());
    assert_eq!(b.entries.lock().unwrap().len(), 1);
    assert_eq!(s.get(c).unwrap().epoch, 1);
    rt.shutdown().await.unwrap();
}

#[derive(Clone, Default)]
struct Policy {
    read_only: Option<bool>,
    audit: Vec<&'static str>,
}
impl Metadata for Policy {
    fn merge(&self, outer: &Self) -> Self {
        Self {
            read_only: outer.read_only.or(self.read_only),
            audit: self.audit.iter().chain(&outer.audit).copied().collect(),
        }
    }
}
struct Inspect;
impl Operation<Registry> for Inspect {
    type Output = (bool, Vec<&'static str>);
    type Metadata = Policy;
    fn execute(
        self,
        _: &Registry,
        metadata: Policy,
    ) -> BoxFuture<'_, Result<Effect<Self::Output>>> {
        Box::pin(async move {
            Ok(Effect::read((
                metadata.read_only.unwrap_or(false),
                metadata.audit,
            )))
        })
    }
}

#[tokio::test]
async fn live_interception_merges_metadata_without_reloading_consumer() {
    let rt = Runtime::new();
    rt.insert(provider("p", Registry::default()), View::default())
        .await
        .unwrap();
    let base = View::default();
    let outer = base
        .intercept(
            KEY,
            Policy {
                read_only: Some(true),
                audit: vec!["context"],
            },
        )
        .unwrap();
    let saved = Arc::new(Mutex::new(None));
    let slot = saved.clone();
    let id = rt
        .insert(
            component(
                "c",
                ComponentSpec::new().inject_with(
                    KEY,
                    Policy {
                        read_only: Some(false),
                        audit: vec!["declared"],
                    },
                ),
                move |ctx| {
                    let slot = slot.clone();
                    async move {
                        *slot.lock().unwrap() = Some(ctx);
                        Ok(())
                    }
                },
            ),
            outer.clone(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let ctx = saved.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctx.call(KEY, Inspect).await.unwrap(),
        (true, vec!["declared", "context"])
    );
    outer
        .update_intercept(
            KEY,
            Policy {
                read_only: Some(false),
                audit: vec!["updated"],
            },
        )
        .unwrap();
    assert_eq!(
        ctx.call(KEY, Inspect).await.unwrap(),
        (false, vec!["declared", "updated"])
    );
    assert_eq!(rt.status().await.unwrap().get(id).unwrap().epoch, 1);
    assert!(base.intercept(KEY, ()).is_ok());
    assert_eq!(
        outer.update_intercept(KEY, ()),
        Err(Error::TypeMismatch("metadata"))
    );
    rt.shutdown().await.unwrap();
}

const MID: Key<()> = Key::new("middle");
#[tokio::test]
async fn dependency_chain_drains_c_then_b_then_a_and_leaves_d_running() {
    let rt = Runtime::new();
    let registry = Registry::default();
    let log = registry.trace.clone();
    let a = rt
        .insert(provider("a", registry), View::default())
        .await
        .unwrap();
    let b_log = log.clone();
    let b = rt
        .insert(
            component(
                "b",
                ComponentSpec::new().inject(KEY).provide(MID),
                move |ctx| {
                    let log = b_log.clone();
                    async move {
                        ctx.effect("b resource", move || async move {
                            Ok(Effect::new(
                                (),
                                Undo::new(move |ctx| async move {
                                    ctx.call(KEY, Count).await?;
                                    record(&log, "b undo");
                                    Ok(())
                                }),
                            ))
                        })
                        .await?;
                        ctx.provide(MID, ()).await
                    }
                },
            ),
            View::default(),
        )
        .await
        .unwrap();
    let c_log = log.clone();
    let c = rt
        .insert(
            component("c", ComponentSpec::new().inject(MID), move |ctx| {
                let log = c_log.clone();
                async move {
                    ctx.effect("c resource", move || async move {
                        Ok(Effect::new(
                            (),
                            Undo::new(move |_| async move {
                                record(&log, "c undo");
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
    let d = rt
        .insert(
            component("d", ComponentSpec::new(), |_| async { Ok(()) }),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    rt.retire(a).await.unwrap();
    let s = settled(&rt).await;
    assert_eq!(*log.lock().unwrap(), ["c undo", "b undo", "provider undo"]);
    for id in [a, b, c] {
        assert_eq!(s.get(id).unwrap().state, FiberState::Inactive);
    }
    assert_eq!(s.get(d).unwrap().epoch, 1);
    assert_eq!(s.get(d).unwrap().state, FiberState::Active);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn inherited_dependencies_pin_provider_until_child_cleanup_finishes() {
    let rt = Runtime::new();
    let registry = Registry::default();
    let log = registry.trace.clone();
    let p = rt
        .insert(provider("p", registry), View::default())
        .await
        .unwrap();
    rt.insert(
        component("parent", ComponentSpec::new().inject(KEY), move |ctx| {
            let log = log.clone();
            async move {
                let child =
                    component("child", ComponentSpec::new(), move |ctx| {
                        let log = log.clone();
                        async move {
                            ctx.effect("child", move || async move {
                                Ok(Effect::new(
                                    (),
                                    Undo::new(move |ctx| async move {
                                        ctx.call(KEY, Count).await?;
                                        record(&log, "child undo");
                                        Ok(())
                                    }),
                                ))
                            })
                            .await
                        }
                    });
                ctx.spawn(child, ctx.view()).await?;
                Ok(())
            }
        }),
        View::default(),
    )
    .await
    .unwrap();
    settled(&rt).await;
    rt.retire(p).await.unwrap();
    let s = settled(&rt).await;
    assert!(s.fibers.iter().all(|f| f.state == FiberState::Inactive));
    let events = rt.status().await.unwrap();
    assert!(events.fibers.iter().any(|f| f.name == "child" && f.retired));
    rt.shutdown().await.unwrap();
}
