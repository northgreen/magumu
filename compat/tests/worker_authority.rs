//! 排队边界实时授权、owner代次与取消租约的真实线程回归。
use composition_compat::*;
use composition_core::{FiberId, Runtime, View};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::{Future, poll_fn},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};
use tokio::sync::oneshot;

async fn install(
    runtime: &Runtime,
    executor: &LocalExecutor,
    interfaces: Interfaces,
    name: &str,
) -> (FiberId, GuestContext) {
    let slot = Rc::new(RefCell::new(None));
    let saved = slot.clone();
    let loader = Loader::new(executor.clone(), interfaces);
    let component = loader
        .native(
            Definition {
                name: name.into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            move |context, _| {
                *saved.borrow_mut() = Some(context);
                Box::pin(async { Ok(Effect::read(Value::Null)) })
            },
        )
        .unwrap();
    let id = runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = slot.borrow_mut().take().unwrap();
    (id, context)
}
async fn block(
    context: &GuestContext,
    dispatcher: LocalDispatcher,
) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, blocked) = std::sync::mpsc::channel();
    let (entered, started) = oneshot::channel();
    let context = context.clone();
    let task = tokio::task::spawn_local(async move {
        context
            .execute(dispatcher, move |_| {
                Box::pin(async move {
                    let _ = entered.send(());
                    let _ = blocked.recv_timeout(Duration::from_secs(5));
                    Ok(Effect::read(Value::Null))
                })
            })
            .await
            .unwrap();
    });
    started.await.unwrap();
    (release, task)
}
async fn retired(runtime: &Runtime, id: FiberId) {
    runtime.retire(id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = runtime.status().await.unwrap();
            if snapshot.get(id).is_none_or(|status| {
                status.retired
                    && status.state == composition_core::FiberState::Inactive
            }) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn abandoned_stale_read_reply_has_no_phantom_residual_effect() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (_, healthy) =
                install(&runtime, &executor, Interfaces::default(), "healthy")
                    .await;
            let (victim_id, victim) =
                install(&runtime, &executor, Interfaces::default(), "victim")
                    .await;
            let mut pool = WorkerPool::start(settings(1)).await.unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let (release, first) = block(&healthy, dispatcher.clone()).await;
            let calls = Arc::new(AtomicUsize::new(0));
            let invoked = calls.clone();
            let mut abandoned =
                Box::pin(dispatcher.execute(victim, move |_| {
                    Box::pin(async move {
                        invoked.fetch_add(1, Ordering::SeqCst);
                        Ok(Effect::read(Value::Null))
                    })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(abandoned.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            drop(abandoned);
            retired(&runtime, victim_id).await;
            release.send(()).unwrap();
            first.await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match pool.close().await {
                        Ok(()) => break,
                        Err(Error::ResidualEffects(_)) => {
                            tokio::task::yield_now().await
                        }
                        Err(error) => {
                            panic!("unexpected shutdown failure: {error}")
                        }
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
fn settings(queue_capacity: usize) -> WorkerSettings {
    WorkerSettings {
        workers: 1,
        queue_capacity,
        max_waiters: 2,
        ..WorkerSettings::default()
    }
}
#[tokio::test]
async fn revocation_while_reserving_rejects_factory_and_object_with_typed_error()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (_, healthy) =
                install(&runtime, &executor, Interfaces::default(), "healthy")
                    .await;
            let factory_grant = CapabilityGrant::default();
            let (_, guarded) = install(
                &runtime,
                &executor,
                Interfaces::default()
                    .guarded(factory_grant.clone())
                    .unwrap(),
                "factory",
            )
            .await;
            let object_grant = CapabilityGrant::default();
            let (_, origin) = install(
                &runtime,
                &executor,
                Interfaces::default().guarded(object_grant.clone()).unwrap(),
                "object",
            )
            .await;
            let mut pool = WorkerPool::start(settings(1)).await.unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let calls = Arc::new(AtomicUsize::new(0));
            let object_calls = calls.clone();
            let object_owner = origin.clone();
            let value = origin
                .execute(dispatcher.clone(), move |executor| {
                    Box::pin(async move {
                        let object = Object::export(
                            &executor,
                            object_owner,
                            Contract {
                                interface: InterfaceId {
                                    namespace: "test".into(),
                                    name: "queued_authority".into(),
                                    major: 1,
                                },
                                types: BTreeMap::new(),
                                methods: BTreeMap::from([(
                                    "call".into(),
                                    Method {
                                        arguments: vec![],
                                        output: Shape::Null,
                                    },
                                )]),
                            },
                            move |_, _, _| {
                                object_calls.fetch_add(1, Ordering::SeqCst);
                                Box::pin(async {
                                    Ok(Effect::read(Value::Null))
                                })
                            },
                        )?;
                        Ok(Effect::read(Value::Object(object)))
                    })
                })
                .await
                .unwrap();
            let Value::Object(object) = value else {
                panic!("object expected")
            };
            let (release, first) = block(&healthy, dispatcher.clone()).await;
            let mut queued =
                Box::pin(dispatcher.execute(healthy.clone(), |_| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(queued.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            let factory_calls = calls.clone();
            let mut factory =
                Box::pin(guarded.execute(dispatcher.clone(), move |_| {
                    Box::pin(async move {
                        factory_calls.fetch_add(1, Ordering::SeqCst);
                        Ok(Effect::read(Value::Null))
                    })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(factory.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            let mut invoke = Box::pin(object.invoke(&healthy, "call", vec![]));
            assert!(
                poll_fn(|cx| Poll::Ready(invoke.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            factory_grant.revoke();
            object_grant.revoke();
            release.send(()).unwrap();
            first.await.unwrap();
            queued.await.unwrap();
            assert_eq!(factory.await.unwrap_err(), Error::CapabilityRevoked);
            assert_eq!(invoke.await.unwrap_err(), Error::CapabilityRevoked);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            drop(object);
            runtime.shutdown().await.unwrap();
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn dequeued_factory_rechecks_revocation_and_retired_owner_before_side_effects()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (_, healthy) =
                install(&runtime, &executor, Interfaces::default(), "healthy")
                    .await;
            let grant = CapabilityGrant::default();
            let (_, guarded) = install(
                &runtime,
                &executor,
                Interfaces::default().guarded(grant.clone()).unwrap(),
                "guarded",
            )
            .await;
            let (victim_id, victim) =
                install(&runtime, &executor, Interfaces::default(), "victim")
                    .await;
            let mut pool = WorkerPool::start(settings(2)).await.unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let (release, first) = block(&healthy, dispatcher.clone()).await;
            let calls = Arc::new(AtomicUsize::new(0));
            let guarded_calls = calls.clone();
            let mut revoked =
                Box::pin(dispatcher.execute(guarded, move |_| {
                    Box::pin(async move {
                        guarded_calls.fetch_add(1, Ordering::SeqCst);
                        Ok(Effect::read(Value::Null))
                    })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(revoked.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            let stale_calls = calls.clone();
            let mut stale = Box::pin(dispatcher.execute(victim, move |_| {
                Box::pin(async move {
                    stale_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Effect::read(Value::Null))
                })
            }));
            assert!(
                poll_fn(|cx| Poll::Ready(stale.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            grant.revoke();
            retired(&runtime, victim_id).await;
            release.send(()).unwrap();
            first.await.unwrap();
            assert_eq!(
                revoked.await.unwrap().value.unwrap_err(),
                Error::CapabilityRevoked
            );
            assert!(matches!(
                stale.await.unwrap().value,
                Err(Error::Core(
                    composition_core::Error::StaleActivation
                        | composition_core::Error::UnknownFiber(_)
                ))
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            runtime.shutdown().await.unwrap();
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn cancelling_pin_replies_and_queued_factory_releases_original_core_lease()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let (_, healthy) =
                install(&runtime, &executor, Interfaces::default(), "healthy")
                    .await;
            let (victim_id, victim) =
                install(&runtime, &executor, Interfaces::default(), "victim")
                    .await;
            let mut pool = WorkerPool::start(settings(1)).await.unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let (release, first) = block(&healthy, dispatcher.clone()).await;
            let mut queued =
                Box::pin(dispatcher.execute(healthy.clone(), |_| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(queued.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            for _ in 0..16 {
                let mut pin = Box::pin(victim.pin_installed());
                assert!(
                    poll_fn(|cx| Poll::Ready(pin.as_mut().poll(cx)))
                        .await
                        .is_pending()
                );
                drop(pin);
            }
            let lease = victim.pin_installed().await.unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let invoked = calls.clone();
            let mut cancelled =
                Box::pin(victim.execute(dispatcher.clone(), move |_| {
                    drop(lease);
                    invoked.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(cancelled.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            drop(cancelled);
            // worker仍被同步阻塞时，目标owner已能退役，直接证明租约计数归还。
            retired(&runtime, victim_id).await;
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            release.send(()).unwrap();
            first.await.unwrap();
            queued.await.unwrap();
            runtime.shutdown().await.unwrap();
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
