//! 共享根和Scope调用的实际资源记账；关闭后旧上下文必须显式失效
use composition_compat::*;
use composition_host::Application;
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "service".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "read".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    }
}

/// 完整应用关闭继续等待真实回执，跨过短Scope的五秒观察窗口。
#[tokio::test]
async fn shutdown_drains_a_slow_final_receipt_before_joining_threads() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new_interactive().await.unwrap();
            app.start().await.unwrap();
            let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
            let installed = gate.clone();
            let service = app
                .provide(contract(), move |owner, executor| {
                    Box::pin(export_gated(owner, executor, installed.clone()))
                })
                .await
                .unwrap();
            let scope = app
                .scope("slow.final.receipt", vec![service.interface.clone()])
                .await
                .unwrap();
            let object = scope.require(&service.interface).await.unwrap();
            scope.call(&object, "read", vec![]).await.unwrap();
            let closing = app.shutdown();
            tokio::pin!(closing);
            tokio::select! {
                result = &mut closing => {
                    panic!("真实回执完成前结束关闭：{result:?}");
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(6)) => {}
            }
            assert!(!app.status().await.unwrap().fibers.is_empty());
            gate.add_permits(1);
            closing.await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

async fn export_gated(
    owner: GuestContext,
    executor: LocalExecutor,
    gate: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<Object> {
    Object::export(&executor, owner, contract(), move |_, _, _| {
        let gate = gate.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::String("slow final receipt".into()),
                Box::new(move |_| {
                    Box::pin(async move {
                        gate.acquire().await.unwrap().forget();
                        Ok(())
                    })
                }),
            ))
        })
    })
}
#[tokio::test]
async fn root_is_shared_and_scoped_calls_are_accounted_and_stale_after_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            let (a, b) = tokio::join!(application.start(), application.start());
            a.unwrap();
            b.unwrap();
            assert_eq!(application.status().await.unwrap().fibers.len(), 1);
            let baseline =
                application.status().await.unwrap().fibers[0].pending_effects;
            for _ in 0..20 {
                let scope =
                    application.scope("short-lived", vec![]).await.unwrap();
                scope.close().await.unwrap();
            }
            assert_eq!(
                application.status().await.unwrap().fibers[0].pending_effects,
                baseline,
                "短作用域不能在应用根积累已无意义的子组件退役回执"
            );
            let count = Rc::new(Cell::new(0));
            let resource = count.clone();
            let service = application
                .provide(contract(), move |owner, executor| {
                    let resource = resource.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            contract(),
                            move |_, _, _| {
                                let resource = resource.clone();
                                Box::pin(async move {
                                    resource.set(resource.get() + 1);
                                    Ok(Effect::new(
                                        Value::String("observable".into()),
                                        Box::new(move |_| {
                                            Box::pin(async move {
                                                resource
                                                    .set(resource.get() - 1);
                                                Ok(())
                                            })
                                        }),
                                    ))
                                })
                            },
                        )
                    })
                })
                .await
                .unwrap();
            let scope = application
                .scope("run", vec![service.interface.clone()])
                .await
                .unwrap();
            let object = scope.require(&service.interface).await.unwrap();
            let context = scope.context();
            assert_eq!(
                scope
                    .call(&object, "read", vec![])
                    .await
                    .unwrap()
                    .string()
                    .unwrap(),
                "observable"
            );
            assert_eq!(count.get(), 1);
            scope.close().await.unwrap();
            assert_eq!(count.get(), 0);
            let short = application
                .scope("discarded-call", vec![service.interface.clone()])
                .await
                .unwrap();
            let short_id = short.id();
            let target = short.require(&service.interface).await.unwrap();
            short.call(&target, "read", vec![]).await.unwrap();
            let retained = short.clone();
            drop(short);
            assert_eq!(count.get(), 1);
            drop(retained);
            application.runtime().settle().await.unwrap();
            assert_eq!(count.get(), 0);
            assert!(
                application.status().await.unwrap().get(short_id).is_none(),
                "丢弃最后一个scope句柄必须通过core清理并移除，不等应用退出"
            );
            assert!(object.invoke(&context, "read", vec![]).await.is_err());
            service.retire().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
