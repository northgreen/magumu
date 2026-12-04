//! 私有调用链跨core及真实worker传播；停止后的服务新根保持拒绝。
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
const A: &str = "test.service-chain-a/v1";
const B: &str = "test.service-chain-b/v1";
fn definition(name: &str, inject: &[&str], provide: &[&str]) -> Definition {
    Definition {
        name: name.into(),
        backend: "native".into(),
        source: String::new(),
        inject: inject.iter().map(|name| (*name).into()).collect(),
        provide: provide.iter().map(|name| (*name).into()).collect(),
    }
}
async fn context(
    runtime: &Runtime,
    loader: &Loader,
    name: &str,
    inject: &[&str],
) -> GuestContext {
    let slot = Rc::new(RefCell::new(None));
    let saved = slot.clone();
    let component = loader
        .native(definition(name, inject, &[]), move |context, _| {
            *saved.borrow_mut() = Some(context);
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        })
        .unwrap();
    runtime.insert(component, View::default()).await.unwrap();
    runtime
        .settle_timeout(Duration::from_secs(3))
        .await
        .unwrap();
    slot.borrow_mut().take().unwrap()
}
#[derive(Clone, Default)]
struct Evidence {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    calls: Arc<AtomicUsize>,
    provider_undos: Arc<AtomicUsize>,
    call_undos: Arc<AtomicUsize>,
    spawned_root_rejected: Arc<AtomicUsize>,
    endpoint: Arc<Mutex<Option<Endpoint>>>,
}
async fn provider(
    builder: &GuestContext,
    loader: &Loader,
    domain: WorkerDomain,
    name: &'static str,
    evidence: Evidence,
) -> composition_core::Component {
    let value = builder
        .execute(domain.dispatcher(), move |executor| {
            Box::pin(async move {
                let factory = executor.clone();
                let endpoint = executor.endpoint(move |owner, _| {
                    let (executor, evidence) =
                        (factory.clone(), evidence.clone());
                    Box::pin(async move {
                        let expected_thread = executor.owner_thread();
                        let called = evidence.clone();
                        let endpoint =
                            executor.endpoint(move |caller, value| {
                                let evidence = called.clone();
                                Box::pin(async move {
                                    assert_eq!(
                                        std::thread::current().id(),
                                        expected_thread
                                    );
                                    evidence
                                        .calls
                                        .fetch_add(1, Ordering::SeqCst);
                                    let Value::Integer(step) = value else {
                                        return Err(Error::ValueType("step"));
                                    };
                                    if step == 0 {
                                        return Ok(Effect::read(
                                            Value::Integer(42),
                                        ));
                                    }
                                    let next = if name == A {
                                        evidence.entered.notify_one();
                                        evidence.release.notified().await;
                                        // 新Tokio任务没有私有调用链，公开in_context也只投影上下文。
                                        let spawned = caller.clone();
                                        let result = tokio::task::spawn_local(
                                            async move {
                                                in_context(
                                                    spawned.clone(),
                                                    spawned.call(
                                                        B,
                                                        Value::Integer(0),
                                                    ),
                                                )
                                                .await
                                            },
                                        )
                                        .await
                                        .unwrap();
                                        assert_eq!(
                                            result.unwrap_err(),
                                            Error::Closed
                                        );
                                        evidence
                                            .spawned_root_rejected
                                            .fetch_add(1, Ordering::SeqCst);
                                        B
                                    } else {
                                        A
                                    };
                                    let value = caller
                                        .call(next, Value::Integer(step - 1))
                                        .await?;
                                    Ok(Effect::new(
                                        value,
                                        Box::new(move |cleanup| {
                                            Box::pin(async move {
                                                assert!(cleanup.is_cleanup());
                                                cleanup
                                                    .call(A, Value::Integer(0))
                                                    .await?;
                                                assert_eq!(
                                                    std::thread::current().id(),
                                                    expected_thread
                                                );
                                                evidence.call_undos.fetch_add(
                                                    1,
                                                    Ordering::SeqCst,
                                                );
                                                Ok(())
                                            })
                                        }),
                                    ))
                                })
                            })?;
                        *evidence.endpoint.lock().unwrap() =
                            Some(endpoint.clone());
                        owner.provide(name, endpoint).await?;
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |cleanup| {
                                Box::pin(async move {
                                    assert!(cleanup.is_cleanup());
                                    tokio::task::yield_now().await;
                                    assert_eq!(
                                        std::thread::current().id(),
                                        expected_thread
                                    );
                                    evidence
                                        .provider_undos
                                        .fetch_add(1, Ordering::SeqCst);
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })?;
                Ok(Effect::read(Value::Handle(endpoint)))
            })
        })
        .await
        .unwrap();
    loader
        .from_factory(
            definition(name, &[], &[name]),
            value.handle().unwrap().clone(),
        )
        .unwrap()
}
#[tokio::test]
async fn stopping_service_roots_preserves_accepted_a_b_a_chain_and_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let interfaces = Interfaces::default();
            interfaces.declare(A).unwrap();
            interfaces.declare(B).unwrap();
            let loader = Loader::new(executor.clone(), interfaces);
            let runtime = Runtime::new_local();
            let builder = context(&runtime, &loader, "builder", &[]).await;
            let mut pool = WorkerPool::start(WorkerSettings {
                workers: 2,
                queue_capacity: 1,
                max_waiters: 2,
                ..WorkerSettings::default()
            })
            .await
            .unwrap();
            let domains: Vec<_> = pool.domains().cloned().collect();
            assert_ne!(domains[0].thread_id(), domains[1].thread_id());
            let a = Evidence::default();
            let b = Evidence::default();
            for (domain, name, evidence) in [
                (domains[0].clone(), A, a.clone()),
                (domains[1].clone(), B, b.clone()),
            ] {
                let component =
                    provider(&builder, &loader, domain, name, evidence).await;
                runtime.insert(component, View::default()).await.unwrap();
                runtime
                    .settle_timeout(Duration::from_secs(3))
                    .await
                    .unwrap();
            }
            let caller = context(&runtime, &loader, "caller", &[A, B]).await;
            let object_calls = Arc::new(AtomicUsize::new(0));
            let object_called = object_calls.clone();
            let object_owner = builder.clone();
            let object = builder
                .execute(domains[0].dispatcher(), move |executor| {
                    Box::pin(async move {
                        let object = Object::export(
                            &executor,
                            object_owner,
                            Contract {
                                interface: InterfaceId {
                                    namespace: "test".into(),
                                    name: "root-chain-object".into(),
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
                                object_called.fetch_add(1, Ordering::SeqCst);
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
            let Value::Object(object) = object else {
                panic!("object expected")
            };
            let accepted = caller.clone();
            let inflight = tokio::task::spawn_local(async move {
                accepted.call(A, Value::Integer(2)).await
            });
            a.entered.notified().await;
            for domain in &domains {
                builder
                    .execute(domain.dispatcher(), move |executor| {
                        Box::pin(async move {
                            assert!(matches!(
                                executor.close().await,
                                Err(Error::ResidualEffects(_))
                            ));
                            Ok(Effect::read(Value::Null))
                        })
                    })
                    .await
                    .unwrap();
            }
            for service in [A, B] {
                assert_eq!(
                    caller.call(service, Value::Integer(0)).await.unwrap_err(),
                    Error::Closed
                );
                assert_eq!(
                    in_context(
                        caller.clone(),
                        caller.call(service, Value::Integer(0))
                    )
                    .await
                    .unwrap_err(),
                    Error::Closed
                );
            }
            let endpoint = a.endpoint.lock().unwrap().clone().unwrap();
            assert_eq!(
                in_context(
                    caller.clone(),
                    caller.invoke(endpoint, Value::Integer(0))
                )
                .await
                .unwrap_err(),
                Error::Closed
            );
            assert_eq!(
                in_context(
                    caller.clone(),
                    object.invoke(&caller, "call", vec![])
                )
                .await
                .unwrap_err(),
                Error::Closed
            );
            assert_eq!(
                in_context(
                    caller.clone(),
                    caller.execute(domains[0].dispatcher(), |_| Box::pin(
                        async {
                            panic!("public context forged a continuation")
                        }
                    ))
                )
                .await
                .unwrap_err(),
                Error::Closed
            );
            assert_eq!(a.calls.load(Ordering::SeqCst), 1);
            assert_eq!(b.calls.load(Ordering::SeqCst), 0);
            assert_eq!(object_calls.load(Ordering::SeqCst), 0);
            a.release.notify_one();
            let value = tokio::time::timeout(Duration::from_secs(3), inflight)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(matches!(value, Value::Integer(42)));
            assert_eq!(a.calls.load(Ordering::SeqCst), 2);
            assert_eq!(b.calls.load(Ordering::SeqCst), 1);
            assert_eq!(a.spawned_root_rejected.load(Ordering::SeqCst), 1);
            runtime.shutdown().await.unwrap();
            assert_eq!(a.calls.load(Ordering::SeqCst), 4);
            assert_eq!(a.call_undos.load(Ordering::SeqCst), 1);
            assert_eq!(b.call_undos.load(Ordering::SeqCst), 1);
            assert_eq!(a.provider_undos.load(Ordering::SeqCst), 1);
            assert_eq!(b.provider_undos.load(Ordering::SeqCst), 1);
            drop(object);
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
