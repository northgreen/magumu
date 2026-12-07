//! 可选依赖的提交、重激活、排空与有界调度参考模型。
#[path = "optional/policy.rs"]
mod policy;
mod support;
use composition_core::*;
use proptest::prelude::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use tokio::sync::Notify;

const OPTIONAL: [Key<u8>; 3] = [
    Key::new("optional.a"),
    Key::new("optional.b"),
    Key::new("optional.c"),
];
const REQUIRED: Key<u8> = Key::new("optional.required");

fn number(key: Key<u8>, value: u8) -> Component {
    component(
        "number",
        ComponentSpec::new().provide(key),
        move |ctx| async move { ctx.provide(key, value).await },
    )
}

async fn schedule(actions: &[u8], mixed: bool) {
    let rt = Runtime::new();
    let mut spec = ComponentSpec::new();
    for key in OPTIONAL {
        spec = spec.inject_optional(key);
    }
    if mixed {
        spec = spec.inject(REQUIRED);
    }
    let saved = Arc::new(Mutex::new(None));
    let saved_activation = saved.clone();
    let consumer = rt
        .insert(
            component("optional", spec, move |ctx| {
                let saved = saved_activation.clone();
                async move {
                    *saved.lock().unwrap() = Some(ctx);
                    Ok(())
                }
            }),
            View::default(),
        )
        .await
        .unwrap();
    let mut providers = [None; 3];
    let mut required = None;
    for action in std::iter::once(&255).chain(actions) {
        let index = usize::from(*action % 4);
        if index == 3 && *action != 255 {
            if let Some(id) = required.take() {
                rt.retire(id).await.unwrap();
                settled(&rt).await;
                rt.remove(id).await.unwrap();
            } else {
                required = Some(
                    rt.insert(number(REQUIRED, 1), View::default())
                        .await
                        .unwrap(),
                );
            }
        } else if *action != 255 {
            if let Some(id) = providers[index] {
                if action & 4 == 0 {
                    rt.retire(id).await.unwrap();
                    settled(&rt).await;
                    rt.remove(id).await.unwrap();
                    providers[index] = None;
                } else {
                    providers[index] = Some(
                        rt.revise(
                            id,
                            number(OPTIONAL[index], *action),
                            View::default(),
                        )
                        .await
                        .unwrap(),
                    );
                }
            } else {
                providers[index] = Some(
                    rt.insert(
                        number(OPTIONAL[index], *action),
                        View::default(),
                    )
                    .await
                    .unwrap(),
                );
            }
        }
        let snapshot = settled(&rt).await;
        let status = snapshot.get(consumer).unwrap();
        let active = !mixed || required.is_some();
        assert_eq!(
            status.state,
            if active {
                FiberState::Active
            } else {
                FiberState::Inactive
            }
        );
        assert_eq!(status.optional.len(), 3);
        assert_eq!(status.required.len(), usize::from(mixed));
        assert!(
            !status
                .blockers
                .iter()
                .any(|blocker| matches!(blocker, Blocker::DependencyCycle(_)))
        );
        if !active {
            let required_missing = status.blockers.iter().any(|blocker| {
                matches!(blocker, Blocker::MissingDependencies(keys)
                    if keys == &vec!["optional.required"])
            });
            assert!(required_missing);
            continue;
        }
        let ctx = saved.lock().unwrap().clone().unwrap();
        for (index, key) in OPTIONAL.iter().enumerate() {
            let owner =
                ctx.optional_service_owner((*key).service()).await.unwrap();
            assert_eq!(
                owner.as_ref().map(|owner| owner.identity().fiber),
                providers[index]
            );
            if providers[index].is_none() {
                assert!(matches!(
                    ctx.service_owner((*key).service()).await,
                    Err(Error::OptionalDependencyMissing(_))
                ));
                let result = ctx
                    .call_owned::<u8, (), u8, _>(*key, |value, _| {
                        Box::pin(async move { Ok(Effect::read(*value)) })
                    })
                    .await;
                assert!(matches!(
                    result,
                    Err(Error::OptionalDependencyMissing(_))
                ));
            }
        }
        assert_eq!(
            status.dependencies.len(),
            providers.iter().flatten().count() + usize::from(mixed)
        );
    }
    rt.shutdown().await.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn optional_schedules_match_committed_reference(
        actions in prop::collection::vec(any::<u8>(), 0..20),
        mixed in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(schedule(&actions, mixed));
    }
}

#[tokio::test]
async fn duplicate_required_dominates_optional_in_both_orders() {
    let rt = Runtime::new();
    for spec in [
        ComponentSpec::new()
            .inject_optional(REQUIRED)
            .inject(REQUIRED),
        ComponentSpec::new()
            .inject(REQUIRED)
            .inject_optional(REQUIRED),
        ComponentSpec::new()
            .inject_optional_service(REQUIRED.service())
            .inject_service(REQUIRED.service()),
        ComponentSpec::new()
            .inject_with(REQUIRED, ())
            .inject_optional_with(REQUIRED, ()),
    ] {
        let id = rt
            .insert(
                component("duplicate", spec, |_| async { Ok(()) }),
                View::default(),
            )
            .await
            .unwrap();
        let snapshot = settled(&rt).await;
        let status = snapshot.get(id).unwrap();
        assert_eq!(status.state, FiberState::Inactive);
        assert_eq!(status.required, vec![REQUIRED.service()]);
        assert!(status.optional.is_empty());
    }
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn optional_replacement_drains_real_calls_and_cleanup_chain() {
    const CHILD: Key<u8> = Key::new("optional.child");
    let rt = Runtime::new();
    let registry = Registry::default();
    let provider_id = rt
        .insert(provider("provider", registry.clone()), View::default())
        .await
        .unwrap();
    settled(&rt).await;
    let saved = Arc::new(Mutex::new(None));
    let activation = saved.clone();
    let consumer = rt
        .insert(
            component(
                "optional",
                ComponentSpec::new().inject_optional(KEY),
                move |ctx| {
                    let saved = activation.clone();
                    async move {
                        if ctx
                            .optional_service_owner(KEY.service())
                            .await?
                            .is_none()
                        {
                            *saved.lock().unwrap() = Some(ctx);
                            return Ok(());
                        }
                        ctx.call(KEY, Register("optional")).await?;
                        ctx.spawn(
                            component(
                                "child",
                                ComponentSpec::new().provide(CHILD),
                                |ctx| async move {
                                    ctx.call(KEY, Register("child")).await?;
                                    ctx.provide(CHILD, 1).await
                                },
                            ),
                            ctx.view(),
                        )
                        .await?;
                        *saved.lock().unwrap() = Some(ctx);
                        Ok(())
                    }
                },
            ),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let old = saved.lock().unwrap().clone().unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let call = {
        let entered = entered.clone();
        let release = release.clone();
        let old = old.clone();
        tokio::spawn(async move {
            old.call_owned::<Registry, (), (), _>(KEY, move |registry, _| {
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    assert!(
                        registry
                            .alive
                            .load(std::sync::atomic::Ordering::SeqCst)
                    );
                    Ok(Effect::read(()))
                })
            })
            .await
        })
    };
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .expect("managed call must enter before provider replacement");
    let replacement = Registry::default();
    let mut lifecycle = rt.subscribe_lifecycle();
    let revision = {
        let rt = rt.clone();
        let replacement = replacement.clone();
        tokio::spawn(async move {
            rt.revise(
                provider_id,
                provider("replacement", replacement),
                View::default(),
            )
            .await
        })
    };
    let snapshot = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = rt.status().await.unwrap();
            if snapshot.get(consumer).unwrap().state == FiberState::Unloading {
                break snapshot;
            }
            lifecycle.changed().await.unwrap();
        }
    })
    .await
    .expect("provider retirement must unload the optional consumer");
    assert_eq!(snapshot.get(consumer).unwrap().state, FiberState::Unloading);
    assert!(registry.alive.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        snapshot.get(consumer).unwrap().dependencies[0].1.fiber,
        provider_id
    );
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .expect("released managed call must complete")
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), revision)
        .await
        .expect("replacement must finish after calls and child cleanup drain")
        .unwrap()
        .unwrap();
    let snapshot = settled(&rt).await;
    assert_eq!(snapshot.get(consumer).unwrap().state, FiberState::Active);
    assert!(snapshot.get(consumer).unwrap().epoch > old.identity().epoch);
    assert!(matches!(
        old.optional_service_owner(KEY.service()).await,
        Err(Error::StaleActivation)
    ));
    let trace = registry.trace.lock().unwrap().clone();
    let provider_undo = trace
        .iter()
        .position(|event| event == "provider undo")
        .unwrap();
    for label in ["remove child", "remove optional"] {
        assert!(
            trace.iter().position(|event| event == label).unwrap()
                < provider_undo
        );
    }
    assert!(registry.entries.lock().unwrap().is_empty());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn absent_committed_binding_never_reads_future_provider_during_cleanup() {
    let rt = Runtime::new();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let saved = Arc::new(Mutex::new(None));
    let activation = saved.clone();
    let cleanup_entered = entered.clone();
    let cleanup_release = release.clone();
    let consumer = rt
        .insert(
            component(
                "absent",
                ComponentSpec::new().inject_optional(REQUIRED),
                move |ctx| {
                    let saved = activation.clone();
                    let entered = cleanup_entered.clone();
                    let release = cleanup_release.clone();
                    async move {
                        let owner = ctx
                            .optional_service_owner(REQUIRED.service())
                            .await?;
                        let absent = owner.is_none();
                        *saved.lock().unwrap() = Some(ctx.clone());
                        if absent {
                            ctx.effect("absence", move || async move {
                                Ok(Effect::new(
                                    (),
                                    Undo::new(move |cleanup| async move {
                                        entered.notify_one();
                                        release.notified().await;
                                        let owner = cleanup
                                            .optional_service_owner(
                                                REQUIRED.service(),
                                            )
                                            .await?;
                                        assert!(owner.is_none());
                                        let result = cleanup
                                            .call_owned::<u8, (), u8, _>(
                                                REQUIRED,
                                                |value, _| {
                                                    Box::pin(async move {
                                                        Ok(Effect::read(*value))
                                                    })
                                                },
                                            )
                                            .await;
                                        assert!(matches!(
                            result,
                            Err(Error::OptionalDependencyMissing(_))
                        ));
                                        Ok(())
                                    }),
                                ))
                            })
                            .await?;
                        }
                        Ok(())
                    }
                },
            ),
            View::default(),
        )
        .await
        .unwrap();
    settled(&rt).await;
    let old = saved.lock().unwrap().clone().unwrap();
    let old_owner = old.owner();
    rt.insert(number(REQUIRED, 9), View::default())
        .await
        .unwrap();
    entered.notified().await;
    assert!(matches!(
        old.optional_service_owner(REQUIRED.service()).await,
        Err(Error::StaleActivation)
    ));
    assert!(matches!(
        old_owner.pin_live().await,
        Err(Error::StaleActivation)
    ));
    release.notify_one();
    assert_eq!(settled(&rt).await.get(consumer).unwrap().epoch, 2);
    assert!(matches!(
        old.optional_service_owner(REQUIRED.service()).await,
        Err(Error::StaleActivation)
    ));
    let current = saved.lock().unwrap().clone().unwrap();
    assert!(
        current
            .optional_service_owner(REQUIRED.service())
            .await
            .unwrap()
            .is_some()
    );
    let undeclared = Key::<u8>::unique("optional.undeclared");
    assert!(matches!(
        current.optional_service_owner(undeclared.service()).await,
        Err(Error::UndeclaredAccess(_))
    ));
    rt.shutdown().await.unwrap();
}
