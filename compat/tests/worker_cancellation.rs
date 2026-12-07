//! 受理后的观察者取消及底层回复遗失仍由同一core接管回执。
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, oneshot};

#[tokio::test]
async fn dropped_raw_reply_is_adopted_by_original_core() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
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
            let mut pool = WorkerPool::start(WorkerSettings {
                workers: 1,
                ..WorkerSettings::default()
            })
            .await
            .unwrap();
            let dispatcher = pool.domains().next().unwrap().dispatcher();
            let (entered, started) = oneshot::channel();
            let release = Arc::new(Notify::new());
            let proceed = release.clone();
            let released = Arc::new(AtomicUsize::new(0));
            let undone = released.clone();
            let waiter = tokio::task::spawn_local(async move {
                dispatcher
                    .execute(context, move |_| {
                        Box::pin(async move {
                            let resource = Rc::new(());
                            let _ = entered.send(());
                            proceed.notified().await;
                            Ok(Effect::new(
                                Value::Null,
                                Box::new(move |_| {
                                    Box::pin(async move {
                                        tokio::task::yield_now().await;
                                        drop(resource);
                                        undone.fetch_add(1, Ordering::SeqCst);
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    })
                    .await
            });
            started.await.unwrap();
            waiter.abort();
            assert!(matches!(waiter.await, Err(error) if error.is_cancelled()));
            release.notify_one();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let snapshot = runtime.status().await.unwrap();
                    if snapshot
                        .fibers
                        .iter()
                        .any(|fiber| fiber.pending_effects == 1)
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            runtime.shutdown().await.unwrap();
            assert_eq!(released.load(Ordering::SeqCst), 1);
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
