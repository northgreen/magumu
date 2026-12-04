//! 同一core跨域服务替换，以及本地状态联合发布的拒绝边界。
use composition_compat::*;
use composition_core::{
    BindingId, DiscoveryChange, FiberId, PublicationResource, RealmId, Runtime,
    View,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
const SERVICE: &str = "test.worker-cutover/v1";
fn definition(name: &str, inject: bool, provide: bool) -> Definition {
    Definition {
        name: name.into(),
        backend: "native".into(),
        source: String::new(),
        inject: if inject { vec![SERVICE.into()] } else { vec![] },
        provide: if provide {
            vec![SERVICE.into()]
        } else {
            vec![]
        },
    }
}
async fn context(
    runtime: &Runtime,
    loader: &Loader,
    name: &str,
    inject: bool,
) -> (FiberId, GuestContext) {
    let slot = Rc::new(RefCell::new(None));
    let saved = slot.clone();
    let component = loader
        .native(definition(name, inject, false), move |context, _| {
            *saved.borrow_mut() = Some(context);
            Box::pin(async { Ok(Effect::read(Value::Null)) })
        })
        .unwrap();
    let id = runtime.insert(component, View::default()).await.unwrap();
    active(runtime, id).await;
    let context = slot.borrow().clone().unwrap();
    (id, context)
}
async fn active(runtime: &Runtime, id: FiberId) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if runtime
                .status()
                .await
                .unwrap()
                .get(id)
                .is_some_and(|status| {
                    status.state == composition_core::FiberState::Active
                })
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
#[derive(Clone)]
struct Evidence {
    activated: Arc<AtomicUsize>,
    cleaned: Arc<AtomicUsize>,
    call_undos: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
impl Default for Evidence {
    fn default() -> Self {
        Self {
            activated: Arc::default(),
            cleaned: Arc::default(),
            call_undos: Arc::default(),
            entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        }
    }
}
async fn provider(
    builder: &GuestContext,
    loader: &Loader,
    domain: WorkerDomain,
    version: i64,
    gated: bool,
    evidence: Evidence,
) -> composition_core::Component {
    let value = builder
        .execute(domain.dispatcher(), move |executor| {
            Box::pin(async move {
                assert_eq!(std::thread::current().id(), domain.thread_id());
                let factory = executor.clone();
                let endpoint = executor.endpoint(move |context, _| {
                    let executor = factory.clone();
                    let evidence = evidence.clone();
                    Box::pin(async move {
                        let owner_thread = executor.owner_thread();
                        assert_eq!(std::thread::current().id(), owner_thread);
                        evidence.activated.fetch_add(1, Ordering::SeqCst);
                        let identity = context.identity();
                        let called = evidence.clone();
                        context
                            .provide(
                                SERVICE,
                                executor.endpoint(move |_, _| {
                                    let called = called.clone();
                                    Box::pin(async move {
                                        assert_eq!(
                                            std::thread::current().id(),
                                            owner_thread
                                        );
                                        if gated {
                                            called.entered.notify_one();
                                            called.release.notified().await;
                                        }
                                        Ok(Effect::new(
                                            Value::List(vec![
                                                Value::Integer(version),
                                                Value::Unsigned(identity.epoch),
                                            ]),
                                            Box::new(move |context| {
                                                Box::pin(async move {
                                                    assert!(
                                                        context.is_cleanup()
                                                    );
                                                    tokio::task::yield_now()
                                                        .await;
                                                    assert_eq!(
                                                        std::thread::current()
                                                            .id(),
                                                        owner_thread
                                                    );
                                                    called
                                                        .call_undos
                                                        .fetch_add(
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
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |context| {
                                Box::pin(async move {
                                    assert!(context.is_cleanup());
                                    tokio::task::yield_now().await;
                                    assert_eq!(
                                        std::thread::current().id(),
                                        owner_thread
                                    );
                                    evidence
                                        .cleaned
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
            definition(&format!("provider-{version}"), false, true),
            value.handle().unwrap().clone(),
        )
        .unwrap()
}
fn change(
    key: composition_core::ServiceKey,
    old: BindingId,
    candidate: BindingId,
) -> DiscoveryChange {
    DiscoveryChange {
        key,
        expected: Some(old),
        candidate,
        view: View::default(),
    }
}
fn result(value: Value, version: i64, epoch: u64) {
    let Value::List(values) = value else {
        panic!("versioned result expected")
    };
    assert!(
        matches!(values.as_slice(), [Value::Integer(actual), Value::Unsigned(actual_epoch)]
        if *actual == version && *actual_epoch == epoch)
    );
}
#[tokio::test]
async fn cross_worker_cutover_preserves_old_inflight_generation_and_undo_affinity()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let interfaces = Interfaces::default();
            interfaces.declare(SERVICE).unwrap();
            let key = interfaces.service_key(SERVICE).unwrap();
            let loader = Loader::new(executor.clone(), interfaces);
            let runtime = Runtime::new_local();
            let (_, builder) =
                context(&runtime, &loader, "builder", false).await;
            let mut pool = WorkerPool::start(WorkerSettings {
                workers: 2,
                queue_capacity: 1,
                ..WorkerSettings::default()
            })
            .await
            .unwrap();
            let domains: Vec<_> = pool.domains().cloned().collect();
            assert_ne!(domains[0].thread_id(), domains[1].thread_id());
            let old_evidence = Evidence::default();
            let new_evidence = Evidence::default();
            let old_component = provider(
                &builder,
                &loader,
                domains[0].clone(),
                1,
                true,
                old_evidence.clone(),
            )
            .await;
            let old_id = runtime
                .insert(old_component, View::default())
                .await
                .unwrap();
            active(&runtime, old_id).await;
            let old = runtime
                .provider(key, View::default())
                .await
                .unwrap()
                .unwrap();
            let staging = View::default()
                .isolate_service(key, RealmId::new())
                .stage_publication(vec![old]);
            let publication = staging.publication().unwrap();
            let candidate_component = provider(
                &builder,
                &loader,
                domains[1].clone(),
                2,
                false,
                new_evidence.clone(),
            )
            .await;
            let new_id = runtime
                .insert(candidate_component, staging.clone())
                .await
                .unwrap();
            active(&runtime, new_id).await;
            let candidate = runtime
                .provider(key, staging.clone())
                .await
                .unwrap()
                .unwrap();
            let (_, old_caller) =
                context(&runtime, &loader, "old-caller", true).await;
            let stale_caller = old_caller.clone();
            let inflight = tokio::task::spawn_local(async move {
                old_caller.call(SERVICE, Value::Null).await
            });
            old_evidence.entered.notified().await;
            let revision = runtime.discovery_revision().await.unwrap();
            let committed = runtime
                .cutover(revision, vec![change(key, old, candidate)])
                .await
                .unwrap();
            assert_eq!(committed.displaced, vec![old_id]);
            assert!(publication.is_visible());
            assert_eq!(
                runtime.provider(key, View::default()).await.unwrap(),
                Some(candidate)
            );
            assert_eq!(old_evidence.cleaned.load(Ordering::SeqCst), 0);
            assert_eq!(old_evidence.call_undos.load(Ordering::SeqCst), 0);
            let (_, new_caller) =
                context(&runtime, &loader, "new-caller", true).await;
            result(
                new_caller.call(SERVICE, Value::Null).await.unwrap(),
                2,
                candidate.epoch,
            );
            old_evidence.release.notify_one();
            result(
                tokio::time::timeout(Duration::from_secs(3), inflight)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                1,
                old.epoch,
            );
            runtime
                .settle_timeout(Duration::from_secs(3))
                .await
                .unwrap();
            assert_eq!(old_evidence.cleaned.load(Ordering::SeqCst), 1);
            assert_eq!(old_evidence.call_undos.load(Ordering::SeqCst), 1);
            assert_eq!(old_evidence.activated.load(Ordering::SeqCst), 1);
            assert_eq!(new_evidence.activated.load(Ordering::SeqCst), 1);
            assert!(matches!(
                stale_caller.call(SERVICE, Value::Null).await,
                Err(Error::Core(composition_core::Error::StaleActivation))
            ));
            runtime.shutdown().await.unwrap();
            assert_eq!(new_evidence.cleaned.load(Ordering::SeqCst), 1);
            assert_eq!(new_evidence.call_undos.load(Ordering::SeqCst), 1);
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn cross_worker_stage_local_rejects_registration_and_cutover_preserving_discovery()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let interfaces = Interfaces::default();
            interfaces.declare(SERVICE).unwrap();
            let key = interfaces.service_key(SERVICE).unwrap();
            let loader = Loader::new(executor.clone(), interfaces);
            let runtime = Runtime::new_local();
            let (_, builder) =
                context(&runtime, &loader, "builder", false).await;
            let mut pool = WorkerPool::start(WorkerSettings {
                workers: 2,
                ..WorkerSettings::default()
            })
            .await
            .unwrap();
            let domains: Vec<_> = pool.domains().cloned().collect();
            let old_evidence = Evidence::default();
            let new_evidence = Evidence::default();
            let old_component = provider(
                &builder,
                &loader,
                domains[0].clone(),
                1,
                false,
                old_evidence.clone(),
            )
            .await;
            let old_id = runtime
                .insert(old_component, View::default())
                .await
                .unwrap();
            active(&runtime, old_id).await;
            let old = runtime
                .provider(key, View::default())
                .await
                .unwrap()
                .unwrap();
            let staging = View::default()
                .isolate_service(key, RealmId::new())
                .stage_publication(vec![old]);
            let publication = staging.publication().unwrap();
            let candidate_component = provider(
                &builder,
                &loader,
                domains[1].clone(),
                2,
                false,
                new_evidence.clone(),
            )
            .await;
            let new_id = runtime
                .insert(candidate_component, staging.clone())
                .await
                .unwrap();
            active(&runtime, new_id).await;
            let candidate = runtime
                .provider(key, staging.clone())
                .await
                .unwrap()
                .unwrap();
            let applied = Arc::new(AtomicUsize::new(0));
            let imported = applied.clone();
            let staged = publication.clone();
            builder
                .execute(domains[1].dispatcher(), move |_| {
                    Box::pin(async move {
                        let state = Rc::new(RefCell::new(0));
                        staged.stage_local(
                            &PublicationResource::default(),
                            || Ok(()),
                            move || {
                                *state.borrow_mut() = 1;
                                imported.fetch_add(1, Ordering::SeqCst);
                            },
                        )?;
                        Ok(Effect::read(Value::Null))
                    })
                })
                .await
                .unwrap();
            let foreign = publication.clone();
            assert_eq!(
                builder
                    .execute(domains[0].dispatcher(), move |_| Box::pin(
                        async move {
                            foreign.stage_local(
                                &PublicationResource::default(),
                                || Ok(()),
                                || {},
                            )?;
                            Ok(Effect::read(Value::Null))
                        }
                    ))
                    .await
                    .unwrap_err(),
                Error::Core(composition_core::Error::InvalidDiscoveryBatch)
            );
            let revision = runtime.discovery_revision().await.unwrap();
            assert_eq!(
                runtime
                    .cutover(revision, vec![change(key, old, candidate)])
                    .await
                    .unwrap_err(),
                composition_core::Error::InvalidDiscoveryBatch
            );
            assert_eq!(runtime.discovery_revision().await.unwrap(), revision);
            assert_eq!(
                runtime.provider(key, View::default()).await.unwrap(),
                Some(old)
            );
            assert_eq!(
                runtime.provider(key, staging).await.unwrap(),
                Some(candidate)
            );
            assert!(!publication.is_visible());
            assert_eq!(applied.load(Ordering::SeqCst), 0);
            let (_, caller) = context(&runtime, &loader, "caller", true).await;
            result(
                caller.call(SERVICE, Value::Null).await.unwrap(),
                1,
                old.epoch,
            );
            runtime.shutdown().await.unwrap();
            assert_eq!(old_evidence.cleaned.load(Ordering::SeqCst), 1);
            assert_eq!(new_evidence.cleaned.load(Ordering::SeqCst), 1);
            pool.close().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
