//! Close停止新根受理，已有入口票据覆盖尚未send及已排队的core操作。
use super::*;
use crate::{Definition, Interfaces, Loader};
use composition_core::{Runtime, View};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

pub(super) async fn harness() -> (LocalExecutor, Runtime, GuestContext) {
    let executor = LocalExecutor::new();
    let slot = Rc::new(RefCell::new(None));
    let saved = slot.clone();
    let loader = Loader::new(executor.clone(), Interfaces::default());
    let component = loader
        .native(
            Definition {
                name: "close-owner".into(),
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
    let runtime = Runtime::new_local();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = slot.borrow_mut().take().unwrap();
    (executor, runtime, context)
}
fn acquired(owner: ThreadId, undos: Arc<AtomicUsize>) -> Effect {
    assert_eq!(thread::current().id(), owner);
    Effect::new(
        Value::Integer(7),
        Box::new(move |context| {
            Box::pin(async move {
                assert!(context.is_cleanup());
                tokio::task::yield_now().await;
                assert_eq!(thread::current().id(), owner);
                undos.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }),
    )
}
#[tokio::test]
async fn close_before_accepted_send_keeps_factory_and_core_owned_undo() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context) = harness().await;
            let dispatcher = executor.dispatcher();
            let permit = dispatcher.reserve(&context, 0).await.unwrap();
            let (accepted, admitted) = oneshot::channel();
            let proceed = Arc::new(Notify::new());
            let gate = proceed.clone();
            let invoked = Arc::new(AtomicUsize::new(0));
            let called = invoked.clone();
            let undos = Arc::new(AtomicUsize::new(0));
            let released = undos.clone();
            let caller = context.clone();
            let new_root = context.clone();
            let owner = executor.owner_thread();
            let call = tokio::task::spawn_local(async move {
                caller
                    .core
                    .effect("accepted before worker send", move || async move {
                        let _ = accepted.send(());
                        gate.notified().await;
                        dispatcher
                            .execute_reserved(context, permit, move |_| {
                                Box::pin(async move {
                                    called.fetch_add(1, Ordering::SeqCst);
                                    Ok(acquired(owner, released))
                                })
                            })
                            .await
                            .map_err(crate::core_error)
                    })
                    .await
                    .unwrap()
                    .unwrap()
            });
            admitted.await.unwrap();
            // core已受理；本地域尚未收到Run。Close须观察尚未发送的票据。
            assert!(matches!(
                executor.close().await,
                Err(Error::ResidualEffects(1))
            ));
            assert_eq!(invoked.load(Ordering::SeqCst), 0);
            assert!(matches!(
                executor
                    .dispatcher()
                    .execute(new_root, |_| Box::pin(async {
                        panic!("new root accepted after stop")
                    }))
                    .await,
                Err(Error::Closed)
            ));
            proceed.notify_one();
            assert!(matches!(call.await.unwrap(), Value::Integer(7)));
            assert_eq!(invoked.load(Ordering::SeqCst), 1);
            assert_eq!(
                runtime.status().await.unwrap().fibers[0].pending_effects,
                1
            );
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
async fn already_sent_run_and_call_behind_close_execute_and_core_cleans_both() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context) = harness().await;
            let runs = Arc::new(AtomicUsize::new(0));
            let calls = Arc::new(AtomicUsize::new(0));
            let undos = Arc::new(AtomicUsize::new(0));
            let owner = executor.owner_thread();
            let call_count = calls.clone();
            let call_undos = undos.clone();
            let endpoint = executor
                .endpoint(move |_, _| {
                    call_count.fetch_add(1, Ordering::SeqCst);
                    let undos = call_undos.clone();
                    Box::pin(async move { Ok(acquired(owner, undos)) })
                })
                .unwrap();
            let run_permit =
                executor.dispatcher().reserve(&context, 0).await.unwrap();
            let call_permit =
                endpoint.reserve(&context, &Value::Null).await.unwrap();
            let (run, ran) = oneshot::channel::<
                Result<composition_core::Effect<Result<Value>>>,
            >();
            let (call, called) = oneshot::channel::<
                Result<composition_core::Effect<Result<Value>>>,
            >();
            let (run_accepted, run_admitted) = oneshot::channel();
            let (call_accepted, call_admitted) = oneshot::channel();
            let run_owner = context.clone();
            let call_owner = context.clone();
            let run_effect = tokio::task::spawn_local(async move {
                run_owner
                    .core
                    .effect("queued factory", move || async move {
                        let _ = run_accepted.send(());
                        ran.await.unwrap().map_err(crate::core_error)
                    })
                    .await
                    .unwrap()
                    .unwrap()
            });
            let call_effect = tokio::task::spawn_local(async move {
                call_owner
                    .core
                    .effect("queued endpoint", move || async move {
                        let _ = call_accepted.send(());
                        called.await.unwrap().map_err(crate::core_error)
                    })
                    .await
                    .unwrap()
                    .unwrap()
            });
            run_admitted.await.unwrap();
            call_admitted.await.unwrap();
            let (close, closed) = oneshot::channel();
            let run_count = runs.clone();
            let run_undos = undos.clone();
            // 连续发送，中间无yield，明确构造Close→Run→Call的队列顺序。
            assert!(executor.tx.send(Command::Close(close)).is_ok());
            assert!(
                executor
                    .tx
                    .send(Command::Run {
                        permit: run_permit,
                        span: tracing::Span::none(),
                        context: context.clone(),
                        factory: Box::new(move |_| {
                            Box::pin(async move {
                                run_count.fetch_add(1, Ordering::SeqCst);
                                Ok(acquired(owner, run_undos))
                            })
                        }),
                        reply: run
                    })
                    .is_ok()
            );
            assert!(
                executor
                    .tx
                    .send(Command::Call {
                        permit: call_permit,
                        span: tracing::Span::none(),
                        grants: Arc::new(vec![]),
                        id: endpoint.0.id,
                        context,
                        value: Value::Null,
                        reply: call
                    })
                    .is_ok()
            );
            assert!(matches!(
                closed.await.unwrap(),
                Err(Error::ResidualEffects(2))
            ));
            assert!(matches!(run_effect.await.unwrap(), Value::Integer(7)));
            assert!(matches!(call_effect.await.unwrap(), Value::Integer(7)));
            assert_eq!(runs.load(Ordering::SeqCst), 1);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                runtime.status().await.unwrap().fibers[0].pending_effects,
                2
            );
            runtime.shutdown().await.unwrap();
            assert_eq!(undos.load(Ordering::SeqCst), 2);
            drop(endpoint);
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn stopping_roots_preserves_nested_callbacks_and_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (executor, runtime, context) = harness().await;
            let dispatcher = executor.dispatcher();
            let nested = Arc::new(AtomicUsize::new(0));
            let calls = nested.clone();
            let owner = context.clone();
            context
                .execute(dispatcher.clone(), move |executor| {
                    Box::pin(async move {
                        let leaf = executor.endpoint(move |_, _| {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Box::pin(async { Ok(Effect::read(Value::Null)) })
                        })?;
                        assert!(matches!(
                            executor.close().await,
                            Err(Error::ResidualEffects(1))
                        ));
                        owner.invoke(leaf.clone(), Value::Null).await?;
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |cleanup| {
                                Box::pin(async move {
                                    cleanup.invoke(leaf, Value::Null).await?;
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })
                .await
                .unwrap();
            assert!(matches!(
                context
                    .execute(dispatcher, |_| Box::pin(async {
                        panic!("new root accepted after stop")
                    }))
                    .await,
                Err(Error::Closed)
            ));
            runtime.shutdown().await.unwrap();
            assert_eq!(nested.load(Ordering::SeqCst), 2);
            executor.close().await.unwrap();
        })
        .await;
}
