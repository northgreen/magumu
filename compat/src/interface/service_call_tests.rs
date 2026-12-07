//! 实际服务调用提交前的票据已绑定同一授权槽；取消准备回复归还票据。
use super::*;
use crate::{Definition, Interfaces, Loader, LocalExecutor};
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};
const NAME: &str = "test.prepared-service/v1";
#[tokio::test]
async fn dropping_service_before_admission_cancels_its_bounded_waiter() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context, _, invoked, undos) =
                harness().await;
            let dispatcher = executor.dispatcher();
            let held = dispatcher.reserve(&context, 0).await.unwrap();
            let mut preparing = Box::pin(context.call(NAME, Value::Null));
            assert!(
                poll_fn(|cx| Poll::Ready(preparing.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let mut probe = Box::pin(dispatcher.reserve(&context, 0));
                    match poll_fn(|cx| Poll::Ready(probe.as_mut().poll(cx)))
                        .await
                    {
                        Poll::Ready(Err(Error::Busy)) => break,
                        Poll::Pending => {
                            drop(probe);
                            tokio::task::yield_now().await;
                        }
                        _ => panic!(
                            "occupied queue unexpectedly admitted a probe"
                        ),
                    }
                }
            })
            .await
            .unwrap();
            // Busy已证明纯准备占据唯一等待者；Drop须在队列仍满时归还它。
            drop(preparing);
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let mut probe = Box::pin(dispatcher.reserve(&context, 0));
                    match poll_fn(|cx| Poll::Ready(probe.as_mut().poll(cx)))
                        .await
                    {
                        Poll::Pending => {
                            drop(probe);
                            break;
                        }
                        Poll::Ready(Err(Error::Busy)) => {
                            tokio::task::yield_now().await
                        }
                        _ => panic!(
                            "occupied queue unexpectedly admitted a probe"
                        ),
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(invoked.load(Ordering::SeqCst), 0);
            drop(held);
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
            assert_eq!(undos.load(Ordering::SeqCst), 0);
        })
        .await;
}
async fn harness() -> (
    LocalExecutor,
    Runtime,
    GuestContext,
    Key<Service>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let executor = LocalExecutor::with_admission(Some(
        crate::admission::Admission::new(1, 1, 1024 * 1024),
    ));
    let interfaces = Interfaces::default();
    interfaces.declare(NAME).unwrap();
    let key = interfaces.key(NAME).unwrap();
    let loader = Loader::new(executor.clone(), interfaces);
    let runtime = Runtime::new_local();
    let invoked = Arc::new(AtomicUsize::new(0));
    let undos = Arc::new(AtomicUsize::new(0));
    let called = invoked.clone();
    let cleaned = undos.clone();
    let local = executor.clone();
    let provider = loader
        .native(
            Definition {
                name: "provider".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![NAME.into()],
            },
            move |context, _| {
                let (executor, calls, undos) =
                    (local.clone(), called.clone(), cleaned.clone());
                Box::pin(async move {
                    context
                        .provide(
                            NAME,
                            executor.endpoint(move |_, _| {
                                calls.fetch_add(1, Ordering::SeqCst);
                                let undos = undos.clone();
                                Box::pin(async move {
                                    Ok(crate::Effect::new(
                                        Value::Integer(9),
                                        Box::new(move |cleanup| {
                                            Box::pin(async move {
                                                assert!(cleanup.is_cleanup());
                                                undos.fetch_add(
                                                    1,
                                                    Ordering::SeqCst,
                                                );
                                                Ok(())
                                            })
                                        }),
                                    ))
                                })
                            })?,
                        )
                        .await?;
                    Ok(crate::Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    runtime.insert(provider, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let caller = loader
        .native(
            Definition {
                name: "caller".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![NAME.into()],
                provide: vec![],
            },
            move |context, _| {
                *slot.borrow_mut() = Some(context);
                Box::pin(async { Ok(crate::Effect::read(Value::Null)) })
            },
        )
        .unwrap();
    runtime.insert(caller, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = saved.borrow_mut().take().unwrap();
    (executor, runtime, context, key, invoked, undos)
}
#[tokio::test]
async fn service_ticket_before_core_invoke_survives_close_and_keeps_undo() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context, key, invoked, undos) =
                harness().await;
            let prepared = context
                .core
                .call(
                    key,
                    Prepare {
                        context: context.clone(),
                        value: Value::Null,
                        source: Source::Root,
                        cancel: CancellationToken::new(),
                    },
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(invoked.load(Ordering::SeqCst), 0);
            assert!(matches!(
                executor.close().await,
                Err(Error::ResidualEffects(1))
            ));
            assert_eq!(
                context.call(NAME, Value::Null).await.unwrap_err(),
                Error::Closed
            );
            let result = context
                .core
                .call(
                    key,
                    Invoke {
                        context: context.clone(),
                        prepared,
                    },
                )
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(result, Value::Integer(9)));
            assert_eq!(invoked.load(Ordering::SeqCst), 1);
            assert!(matches!(
                executor.close().await,
                Err(Error::ResidualEffects(1))
            ));
            runtime.shutdown().await.unwrap();
            assert_eq!(undos.load(Ordering::SeqCst), 1);
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn cancelled_prepare_reply_releases_ticket_without_guest_work() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context, key, invoked, undos) =
                harness().await;
            let mut preparing = Box::pin(context.core.call(
                key,
                Prepare {
                    context: context.clone(),
                    value: Value::Null,
                    source: Source::Root,
                    cancel: CancellationToken::new(),
                },
            ));
            assert!(
                poll_fn(|cx| Poll::Ready(preparing.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            drop(preparing);
            runtime
                .settle_timeout(Duration::from_secs(3))
                .await
                .unwrap();
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
            assert_eq!(invoked.load(Ordering::SeqCst), 0);
            assert_eq!(undos.load(Ordering::SeqCst), 0);
        })
        .await;
}
