//! 独立根调用推进及退役时受理操作的合作取消与排空。
use super::*;
use crate::TaskHandle;
use tokio::sync::Notify;

fn on_local(future: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(async {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .unwrap();
    }));
}

async fn independent_roots(stop_after: usize) {
    let (executor, runtime, context) = close_tests::harness().await;
    let object =
        Object::export(&executor, context.clone(), contract(), |_, _, _| {
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        })
        .unwrap();
    let progress = Rc::new(Cell::new(0));
    let advanced = Rc::new(Notify::new());
    let count = progress.clone();
    let notify = advanced.clone();
    let producer = TaskHandle::spawn(move |cancel| {
        Box::pin(async move {
            while !cancel.is_cancelled() {
                assert!(matches!(Source::capture(false), Source::Root));
                object.invoke(&context, "run", vec![]).await?;
                count.set(count.get() + 1);
                notify.notify_one();
            }
            cancel.cancelled().await;
            Ok(Value::Null)
        })
    });
    let stop = producer.clone();
    let observed = progress.clone();
    let heartbeat = tokio::task::spawn_local(async move {
        let mut beats = 0;
        while observed.get() < stop_after {
            advanced.notified().await;
            beats += 1;
        }
        stop.cancel();
        beats
    });
    producer.result().await.unwrap();
    assert!(heartbeat.await.unwrap() > 0);
    assert!(progress.get() >= stop_after);
    runtime.shutdown().await.unwrap();
    executor.close().await.unwrap();
}

async fn retire_during_calls(stop_after: usize) {
    let (executor, runtime, context) = close_tests::harness().await;
    let owner = runtime.status().await.unwrap().fibers[0].id;
    let resources = Rc::new(Cell::new(0));
    let acquired = resources.clone();
    let entered = Rc::new(Notify::new());
    let started = entered.clone();
    let release = Rc::new(Notify::new());
    let proceed = release.clone();
    let object = Object::export(
        &executor,
        context.clone(),
        contract(),
        move |_, _, _| {
            let acquired = acquired.clone();
            let started = started.clone();
            let proceed = proceed.clone();
            Box::pin(async move {
                acquired.set(acquired.get() + 1);
                if acquired.get() == stop_after {
                    started.notify_one();
                    proceed.notified().await;
                }
                Ok(Effect::new(
                    Value::Null,
                    Box::new(move |_| {
                        Box::pin(async move {
                            tokio::task::yield_now().await;
                            acquired.set(acquired.get() - 1);
                            Ok(())
                        })
                    }),
                ))
            })
        },
    )
    .unwrap();
    let caller = context.clone();
    let called = object.clone();
    let completed = Rc::new(Cell::new(false));
    let finished = completed.clone();
    let producer = TaskHandle::spawn(move |cancel| {
        Box::pin(async move {
            while !cancel.is_cancelled() {
                called.invoke(&caller, "run", vec![]).await?;
            }
            cancel.cancelled().await;
            finished.set(true);
            Ok(Value::Null)
        })
    });
    entered.notified().await;
    runtime.retire(owner).await.unwrap();
    producer.cancel();
    let snapshot = runtime.status().await.unwrap();
    let status = snapshot.get(owner).unwrap();
    assert!(status.retired);
    assert_eq!(status.state, composition_core::FiberState::Unloading);
    assert!(!completed.get());
    assert_eq!(resources.get(), stop_after);
    assert!(matches!(
        object.pin_live_owner().await,
        Err(Error::Core(composition_core::Error::StaleActivation))
    ));
    release.notify_one();
    producer.result().await.unwrap();
    assert!(completed.get());
    runtime.settle().await.unwrap();
    assert_eq!(resources.get(), 0);
    assert!(matches!(
        object.invoke(&context, "run", vec![]).await,
        Err(Error::Core(composition_core::Error::StaleActivation))
    ));
    runtime.shutdown().await.unwrap();
    executor.close().await.unwrap();
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(8))]
    #[test]
    fn independent_short_roots_allow_heartbeat_and_task_cancellation(
        stop_after in 64usize..256,
    ) {
        on_local(independent_roots(stop_after));
    }

    #[test]
    fn retirement_drains_accepted_call_after_task_cancellation(
        stop_after in 2usize..65,
    ) {
        on_local(retire_during_calls(stop_after));
    }
}
