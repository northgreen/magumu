//! 真实受管对象链保持后台进度、取消观察及错误回执清理。
use super::*;
use crate::{Contract, InterfaceId, Method, Object, Shape};
use std::time::Duration;

#[path = "executor_cooperative_regressions.rs"]
mod regressions;

fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "cooperative".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "run".into(),
            Method {
                arguments: vec![],
                output: Shape::Null,
            },
        )]),
    }
}

#[tokio::test]
async fn ready_object_loop_observes_background_cancel_and_drains() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                let (executor, runtime, context) = close_tests::harness().await;
                let object = Object::export(
                    &executor,
                    context.clone(),
                    contract(),
                    |_, _, _| Box::pin(async { Ok(Effect::read(Value::Null)) }),
                )
                .unwrap();
                let progress = Rc::new(Cell::new(0usize));
                let cancelled = Rc::new(Cell::new(false));
                let observed = progress.clone();
                let signal = cancelled.clone();
                let background = tokio::task::spawn_local(async move {
                    while observed.get() < 32 {
                        tokio::task::yield_now().await;
                    }
                    signal.set(true);
                });
                let count = progress.clone();
                let loop_object = Object::export(
                    &executor,
                    context.clone(),
                    contract(),
                    move |ctx, _, _| {
                        let object = object.clone();
                        let cancelled = cancelled.clone();
                        let count = count.clone();
                        Box::pin(async move {
                            while !cancelled.get() {
                                object.invoke(&ctx, "run", vec![]).await?;
                                count.set(count.get() + 1);
                                assert!(count.get() <= 512);
                            }
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
                loop_object.invoke(&context, "run", vec![]).await.unwrap();
                background.await.unwrap();
                assert!(progress.get() >= 32);
                runtime.shutdown().await.unwrap();
                executor.close().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn failed_call_and_invalid_output_keep_async_undo() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(3), async {
                let (executor, runtime, context) = close_tests::harness().await;
                let resources = Rc::new(Cell::new(0));
                for failed in [true, false] {
                    let acquired = resources.clone();
                    let object = Object::export(
                        &executor,
                        context.clone(),
                        contract(),
                        move |_, _, _| {
                            let acquired = acquired.clone();
                            Box::pin(async move {
                                acquired.set(acquired.get() + 1);
                                let undo: LocalUndo = Box::new(move |_| {
                                    Box::pin(async move {
                                        tokio::task::yield_now().await;
                                        acquired.set(acquired.get() - 1);
                                        Ok(())
                                    })
                                });
                                Ok(if failed {
                                    Effect::failed(Error::Closed, Some(undo))
                                } else {
                                    Effect::new(Value::Bool(true), undo)
                                })
                            })
                        },
                    )
                    .unwrap();
                    let result = object.invoke(&context, "run", vec![]).await;
                    if failed {
                        assert!(matches!(result, Err(Error::Closed)));
                    } else {
                        assert!(matches!(
                            result,
                            Err(Error::InvalidValue { .. })
                        ));
                    }
                }
                assert_eq!(resources.get(), 2);
                runtime.shutdown().await.unwrap();
                assert_eq!(resources.get(), 0);
                executor.close().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}
