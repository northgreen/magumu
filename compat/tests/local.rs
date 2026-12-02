//! !Send工厂与逆操作始终留在所属线程；取消等待不取消core已接受工作
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    thread,
    time::Duration,
};
use tokio::sync::Notify;

fn definition(name: &str) -> Definition {
    Definition {
        name: name.into(),
        backend: "native".into(),
        source: String::new(),
        inject: vec![],
        provide: vec![],
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_send_factories_inverses_and_cancelled_waiters_stay_on_owner_thread()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let owner = thread::current().id();
            let ex = LocalExecutor::new();
            let interfaces = Interfaces::default();
            let loader = Loader::new(ex.clone(), interfaces);
            let rt = Runtime::new_local();
            let saved = Rc::new(RefCell::new(None));
            let slot = saved.clone();
            let c = loader
                .native(definition("native"), move |ctx, _| {
                    assert_eq!(thread::current().id(), owner);
                    let slot = slot.clone();
                    Box::pin(async move {
                        *slot.borrow_mut() = Some(ctx);
                        Ok(Effect::read(Value::Null))
                    })
                })
                .unwrap();
            let id = rt.insert(c, View::default()).await.unwrap();
            rt.settle().await.unwrap();
            let ctx = saved.borrow().clone().unwrap();
            // The lease is returned inside the channel message, so a cancelled
            // request cannot strand an owner's in-flight counter.
            for _ in 0..16 {
                let clone = ctx.clone();
                let waiter = tokio::task::spawn_local(async move {
                    clone.pin_installed().await
                });
                tokio::task::yield_now().await;
                waiter.abort();
                let _ = waiter.await;
            }
            let count = Rc::new(Cell::new(0));
            let resource = count.clone();
            let entered = Rc::new(Notify::new());
            let started = entered.clone();
            let release = Rc::new(Notify::new());
            let proceed = release.clone();
            let endpoint = ex
                .endpoint(move |_, _| {
                    let (resource, started, proceed) =
                        (resource.clone(), started.clone(), proceed.clone());
                    Box::pin(async move {
                        assert_eq!(thread::current().id(), owner);
                        resource.set(resource.get() + 1);
                        started.notify_one();
                        proceed.notified().await;
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |_| {
                                Box::pin(async move {
                                    assert_eq!(thread::current().id(), owner);
                                    resource.set(resource.get() - 1);
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })
                .unwrap();
            let call = tokio::task::spawn_local(async move {
                ctx.invoke(endpoint, Value::Null).await
            });
            entered.notified().await;
            assert!(matches!(ex.close().await, Err(Error::ResidualEffects(_))));
            call.abort();
            rt.retire(id).await.unwrap();
            assert!(matches!(
                rt.settle_timeout(Duration::from_millis(5)).await,
                Err(composition_core::Error::TransitionStalled(_))
            ));
            assert_eq!(count.get(), 1);
            release.notify_one();
            rt.settle_timeout(Duration::from_secs(3)).await.unwrap();
            assert_eq!(count.get(), 0);
            rt.shutdown().await.unwrap();
            ex.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn dynamic_interface_identities_do_not_collide_or_leak_names_to_static_memory()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let ex = LocalExecutor::new();
            let interfaces = Interfaces::default();
            for i in 0..12 {
                interfaces.declare(&format!("generated.{i}/v1")).unwrap();
            }
            assert!(matches!(
                interfaces.declare("generated.0/v1"),
                Err(Error::Duplicate(_))
            ));
            assert!(matches!(
                interfaces.declare("unversioned"),
                Err(Error::InvalidDefinition(_))
            ));
            let loader = Loader::new(ex.clone(), interfaces);
            let rt = Runtime::new_local();
            for i in 0..12 {
                let name = format!("generated.{i}/v1");
                let mut def = definition(&format!("provider-{i}"));
                def.provide = vec![name.clone()];
                let local = ex.clone();
                let component = loader
                    .native(def, move |ctx, _| {
                        let name = name.clone();
                        let local = local.clone();
                        Box::pin(async move {
                            ctx.provide(
                                &name,
                                local.endpoint(|_, arg| {
                                    Box::pin(
                                        async move { Ok(Effect::read(arg)) },
                                    )
                                })?,
                            )
                            .await?;
                            Ok(Effect::read(Value::Null))
                        })
                    })
                    .unwrap();
                rt.insert(component, View::default()).await.unwrap();
            }
            let snapshot = rt.settle().await.unwrap();
            assert_eq!(snapshot.fibers.len(), 12);
            assert!(
                snapshot
                    .fibers
                    .iter()
                    .all(|f| f.state == composition_core::FiberState::Active)
            );
            rt.shutdown().await.unwrap();
            ex.close().await.unwrap();
        })
        .await;
}
