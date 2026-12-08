//! 小规模真实线程、归属、重入与取消验收。
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    rc::Rc,
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

async fn context(executor: &LocalExecutor) -> (Runtime, GuestContext) {
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let loader = Loader::new(executor.clone(), Interfaces::default());
    let component = loader
        .native(
            Definition {
                name: "owner".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            move |context, _| {
                *slot.borrow_mut() = Some(context);
                Box::pin(async { Ok(Effect::read(Value::Null)) })
            },
        )
        .unwrap();
    let runtime = Runtime::new_local();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = saved.borrow().clone().unwrap();
    (runtime, context)
}
fn settings() -> WorkerSettings {
    WorkerSettings {
        workers: 2,
        queue_capacity: 1,
        max_waiters: 1,
        max_payload_bytes: 8 * 1024 * 1024,
    }
}
struct OwnedDrop(thread::ThreadId, Arc<AtomicUsize>);
impl Drop for OwnedDrop {
    fn drop(&mut self) {
        assert_eq!(thread::current().id(), self.0);
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}
thread_local! { static TLS: RefCell<Option<OwnedDrop>> = const { RefCell::new(None) }; }
struct FinalGuard(Arc<AtomicUsize>);
impl Drop for FinalGuard {
    fn drop(&mut self) {
        assert_eq!(self.0.load(Ordering::SeqCst), 2);
    }
}
#[tokio::test]
async fn real_threads_barrier_async_undo_drop_and_tls_join() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let (runtime, context) = context(&executor).await;
            let mut pool = WorkerPool::start(settings()).await.unwrap();
            let domains: Vec<_> = pool.domains().cloned().collect();
            assert_ne!(domains[0].id(), domains[1].id());
            assert_ne!(domains[0].thread_id(), domains[1].thread_id());
            let tls = Arc::new(AtomicUsize::new(0));
            let drops = Arc::new(AtomicUsize::new(0));
            let undos = Arc::new(AtomicUsize::new(0));
            pool.keep_alive(FinalGuard(tls.clone()));
            let barrier = Arc::new(Barrier::new(2));
            let mut calls = Vec::new();
            for domain in domains {
                let (tls, drops, undos, barrier, context) = (
                    tls.clone(),
                    drops.clone(),
                    undos.clone(),
                    barrier.clone(),
                    context.clone(),
                );
                calls.push(tokio::task::spawn_local(async move {
                    context
                        .execute(domain.dispatcher(), move |local| {
                            Box::pin(async move {
                                assert_eq!(
                                    thread::current().id(),
                                    domain.thread_id()
                                );
                                TLS.with(|slot| {
                                    *slot.borrow_mut() =
                                        Some(OwnedDrop(domain.thread_id(), tls))
                                });
                                barrier.wait();
                                let resource = Rc::new(OwnedDrop(
                                    local.owner_thread(),
                                    drops,
                                ));
                                let endpoint_resource = resource.clone();
                                let endpoint =
                                    local.endpoint(move |_, value| {
                                        assert_eq!(
                                            thread::current().id(),
                                            endpoint_resource.0
                                        );
                                        Box::pin(async move {
                                            Ok(Effect::read(value))
                                        })
                                    })?;
                                Ok(Effect::new(
                                    Value::Handle(endpoint),
                                    Box::new(move |_| {
                                        Box::pin(async move {
                                            tokio::task::yield_now().await;
                                            assert_eq!(
                                                thread::current().id(),
                                                resource.0
                                            );
                                            undos
                                                .fetch_add(1, Ordering::SeqCst);
                                            Ok(())
                                        })
                                    }),
                                ))
                            })
                        })
                        .await
                        .unwrap()
                }));
            }
            let mut endpoints = Vec::new();
            for call in calls {
                endpoints.push(call.await.unwrap());
            }
            assert!(matches!(
                pool.close().await,
                Err(Error::ResidualEffects(_))
            ));
            assert_eq!(pool.domains().len(), 2);
            for endpoint in &endpoints {
                assert!(matches!(
                    context
                        .invoke(
                            endpoint.handle().unwrap().clone(),
                            Value::Integer(7)
                        )
                        .await
                        .unwrap(),
                    Value::Integer(7)
                ));
            }
            runtime.shutdown().await.unwrap();
            assert_eq!(undos.load(Ordering::SeqCst), 2);
            drop(endpoints);
            pool.close().await.unwrap();
            assert_eq!(drops.load(Ordering::SeqCst), 2);
            assert_eq!(tls.load(Ordering::SeqCst), 2);
            assert_eq!(pool.domains().len(), 0);
            executor.close().await.unwrap();
        })
        .await;
}
async fn endpoint(
    context: &GuestContext,
    domain: &WorkerDomain,
    next: Option<Endpoint>,
) -> Endpoint {
    context
        .execute(domain.dispatcher(), move |local| {
            Box::pin(async move {
                let endpoint = local.endpoint(move |context, value| {
                    let next = next.clone();
                    Box::pin(async move {
                        match next {
                            Some(next) => Ok(Effect::read(
                                context.invoke(next, value).await?,
                            )),
                            None => Ok(Effect::read(value)),
                        }
                    })
                })?;
                Ok(Effect::read(Value::Handle(endpoint)))
            })
        })
        .await
        .unwrap()
        .handle()
        .unwrap()
        .clone()
}
#[tokio::test]
async fn queue_limit_one_allows_a_b_a_callback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let (runtime, context) = context(&executor).await;
            let mut pool = WorkerPool::start(settings()).await.unwrap();
            let domains: Vec<_> = pool.domains().cloned().collect();
            let leaf = endpoint(&context, &domains[0], None).await;
            let b = endpoint(&context, &domains[1], Some(leaf)).await;
            let a = endpoint(&context, &domains[0], Some(b)).await;
            let value = tokio::time::timeout(
                Duration::from_secs(3),
                context.invoke(a, Value::Integer(42)),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(matches!(value, Value::Integer(42)));
            runtime.shutdown().await.unwrap();
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn bounded_waiters_cancel_before_acceptance_and_recover() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let (runtime, context) = context(&executor).await;
            let mut pool = WorkerPool::start(WorkerSettings {
                workers: 1,
                ..settings()
            })
            .await
            .unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let (entered, started) = oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let first_context = context.clone();
            let first_dispatcher = dispatcher.clone();
            let first = tokio::task::spawn_local(async move {
                first_context
                    .execute(first_dispatcher, move |_| {
                        Box::pin(async move {
                            let _ = entered.send(());
                            blocked
                                .recv_timeout(Duration::from_secs(5))
                                .unwrap();
                            Ok(Effect::read(Value::Null))
                        })
                    })
                    .await
                    .unwrap()
            });
            started.await.unwrap();
            let executed = Arc::new(AtomicUsize::new(0));
            let count = executed.clone();
            let mut queued =
                Box::pin(dispatcher.execute(context.clone(), move |_| {
                    Box::pin(async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        Ok(Effect::read(Value::Null))
                    })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(queued.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            let mut waiting =
                Box::pin(dispatcher.execute(context.clone(), |_| {
                    Box::pin(async { panic!("cancelled factory executed") })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            assert!(matches!(
                dispatcher
                    .execute(context.clone(), |_| Box::pin(async {
                        Ok(Effect::read(Value::Null))
                    }))
                    .await,
                Err(Error::Busy)
            ));
            drop(waiting);
            let mut replacement =
                Box::pin(dispatcher.execute(context.clone(), |_| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                }));
            assert!(
                poll_fn(|cx| Poll::Ready(replacement.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            drop(replacement);
            release.send(()).unwrap();
            first.await.unwrap();
            queued.await.unwrap();
            assert_eq!(executed.load(Ordering::SeqCst), 1);
            runtime.shutdown().await.unwrap();
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
