//! 跨真实线程沿同一core图调用与回收，测试仅使用本地服务。
use composition_compat::*;
use composition_host::{
    Application, ExecutionHandle, ExecutionScope, ExecutionSettings,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "thread-execution".into(),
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
fn assert_send_sync<T: Send + Sync>() {}

#[tokio::test]
async fn cancelled_observer_during_compute_drain_still_commits_configuration() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = ExecutionSettings {
                workers: 2,
                cpu_concurrency: 1,
                ..ExecutionSettings::default()
            };
            let app =
                Application::with_execution_settings(settings.clone()).unwrap();
            app.start().await.unwrap();
            let old_compute = app.compute();
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let compute = old_compute.clone();
            let running = tokio::task::spawn_local(async move {
                compute
                    .run(1, move || {
                        entered.send(()).unwrap();
                        let _ = blocked.recv();
                    })
                    .await
            });
            started.await.unwrap();
            let compute = old_compute.clone();
            let waiting =
                tokio::task::spawn_local(
                    async move { compute.run(1, || ()).await },
                );
            let owner = app.clone();
            let candidate = settings.clone();
            let observer = tokio::task::spawn_local(async move {
                owner.configure_execution(candidate).await
            });
            // 旧池close关闭等待许可，这一真实通知精确锚定事务的排空阶段。
            assert!(matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    waiting,
                )
                .await
                .unwrap()
                .unwrap(),
                Err(Error::Closed)
            ));
            assert!(old_compute.status().closed);
            assert!(app.workers().is_none());
            observer.abort();
            assert!(observer.await.unwrap_err().is_cancelled());
            release.send(()).unwrap();
            running.await.unwrap().unwrap();
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                app.configure_execution(settings),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(app.workers().unwrap().len(), 2);
            assert!(!app.compute().status().closed);
            app.compute().run(1, || 42).await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

struct ThreadExit(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ThreadExit {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}
std::thread_local! {
    static THREAD_EXIT: std::cell::RefCell<Option<ThreadExit>> =
        const { std::cell::RefCell::new(None) };
}
struct FinalCodeGuard {
    exited: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    compute: composition_host::compute::ComputePool,
}
impl Drop for FinalCodeGuard {
    fn drop(&mut self) {
        assert_eq!(self.exited.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(self.compute.status().closed);
        assert_eq!(self.compute.status().active, 0);
    }
}

#[tokio::test]
async fn cancelled_configuration_keeps_startup_owned_until_shutdown() {
    use std::{future::Future, task::Poll};
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let original_compute = app.compute();
            {
                let configure = app.configure_execution(ExecutionSettings {
                    workers: 2,
                    ..ExecutionSettings::default()
                });
                tokio::pin!(configure);
                std::future::poll_fn(|context| {
                    assert!(matches!(
                        configure.as_mut().poll(context),
                        Poll::Pending
                    ));
                    Poll::Ready(())
                })
                .await;
            }
            assert!(!original_compute.status().closed);
            assert!(app.workers().is_none());
            app.shutdown().await.unwrap();
            assert!(original_compute.status().closed);
        })
        .await;
}

#[tokio::test]
async fn application_joins_and_drains_compute_before_final_code_release() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let settings = ExecutionSettings {
                workers: 2,
                cpu_concurrency: 1,
                ..ExecutionSettings::default()
            };
            app.configure_execution(settings.clone()).await.unwrap();
            app.configure_execution(settings.clone()).await.unwrap();
            let domains = app.workers().unwrap();
            assert_eq!(domains.len(), 2);
            assert_ne!(domains[0].thread_id(), domains[1].thread_id());
            assert!(
                app.configure_execution(ExecutionSettings {
                    workers: 1,
                    ..settings
                })
                .await
                .is_err()
            );
            let caller = app.scope("worker-owner", vec![]).await.unwrap();
            let context = caller.context();
            let exited =
                std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            app.retain_execution_code(FinalCodeGuard {
                exited: exited.clone(),
                compute: app.compute(),
            })
            .await
            .unwrap();
            for domain in &domains {
                let exited = exited.clone();
                context
                    .execute(domain.dispatcher(), move |_| {
                        Box::pin(async move {
                            THREAD_EXIT.with(|slot| {
                                *slot.borrow_mut() = Some(ThreadExit(exited));
                            });
                            Ok(Effect::read(Value::Null))
                        })
                    })
                    .await
                    .unwrap();
            }
            let handle = app.execution_handle().unwrap();
            let expected_parent = caller.id();
            let expected_thread = domains[0].thread_id();
            context
                .execute(domains[0].dispatcher(), move |executor| {
                    Box::pin(async move {
                        assert_eq!(
                            std::thread::current().id(),
                            expected_thread
                        );
                        let host = handle.local(executor);
                        let scope = host.scope("pool-child", vec![]).await?;
                        let snapshot = host.status().await?;
                        assert_eq!(
                            snapshot.get(scope.id()).unwrap().parent,
                            Some(expected_parent)
                        );
                        scope.close().await?;
                        Ok(Effect::read(Value::Null))
                    })
                })
                .await
                .unwrap();
            caller.close().await.unwrap();
            let compute = app.compute();
            app.shutdown().await.unwrap();
            assert!(app.workers().is_none());
            assert!(compute.status().closed);
            assert!(matches!(
                app.configure_execution(ExecutionSettings::default()).await,
                Err(Error::Closed)
            ));
        })
        .await;
}

#[tokio::test]
async fn worker_uses_same_runtime_and_reclaims_call_receipts() {
    assert_send_sync::<ExecutionHandle>();
    assert_send_sync::<ExecutionScope>();
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            assert!(matches!(app.execution_handle(), Err(Error::Closed)));
            app.start().await.unwrap();
            let count = Rc::new(Cell::new(0));
            let resource = count.clone();
            let main_thread = std::thread::current().id();
            let service = app
                .provide(contract(), move |owner, executor| {
                    let resource = resource.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            contract(),
                            move |_, _, _| {
                                assert_eq!(
                                    std::thread::current().id(),
                                    main_thread
                                );
                                let resource = resource.clone();
                                Box::pin(async move {
                                    resource.set(resource.get() + 1);
                                    Ok(Effect::new(
                                        Value::String("shared".into()),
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
            let handle = app.execution_handle().unwrap();
            let expected = handle.clone();
            let instance = app.instance_id().to_owned();
            let started_at = app.started_at();
            let interface = service.interface.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            let worker = std::thread::spawn(move || {
                assert_ne!(std::thread::current().id(), main_thread);
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(tokio::task::LocalSet::new().run_until(
                    async {
                        let executor = LocalExecutor::new();
                        let host = handle.local(executor.clone());
                        assert_eq!(host.instance_id(), instance);
                        assert_eq!(host.started_at(), started_at);
                        assert!(
                            host.execution_handle().same_instance(&expected)
                        );
                        let scope = host
                            .scope("worker-run", vec![interface.clone()])
                            .await
                            .unwrap();
                        let id = scope.id();
                        assert!(host.status().await.unwrap().get(id).is_some());
                        let object = scope.require(&interface).await.unwrap();
                        let stale = scope.context();
                        assert_eq!(
                            scope
                                .call(&object, "read", vec![])
                                .await
                                .unwrap()
                                .string()
                                .unwrap(),
                            "shared"
                        );
                        scope.close().await.unwrap();
                        assert!(host.status().await.unwrap().get(id).is_none());
                        assert!(
                            object
                                .invoke(&stale, "read", vec![])
                                .await
                                .is_err()
                        );
                        executor.close().await.unwrap();
                        send.send(()).unwrap();
                    },
                ));
            });
            tokio::time::timeout(std::time::Duration::from_secs(10), receive)
                .await
                .unwrap()
                .unwrap();
            worker.join().unwrap();
            assert_eq!(count.get(), 0);
            let handle = app.execution_handle().unwrap();
            app.shutdown().await.unwrap();
            let local = handle.local(LocalExecutor::new());
            assert!(matches!(
                local.scope("late", vec![]).await,
                Err(Error::Closed)
            ));
            local.executor().close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn dropped_worker_scope_and_foreign_parent_are_checked() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            let foreign = Application::new();
            app.start().await.unwrap();
            foreign.start().await.unwrap();
            let local = app.execution_handle().unwrap().local(app.executor());
            local.cancellation().cancel();
            assert!(!app.cancellation().is_cancelled());
            let parent = foreign.scope("foreign", vec![]).await.unwrap();
            assert!(matches!(
                local.scope_in(&parent.context(), "invalid", vec![]).await,
                Err(Error::InvalidDefinition(_))
            ));
            let scope = local.scope("drop", vec![]).await.unwrap();
            let id = scope.id();
            let clone = scope.clone();
            drop(scope);
            assert!(app.status().await.unwrap().get(id).is_some());
            drop(clone);
            app.runtime().settle().await.unwrap();
            assert!(app.status().await.unwrap().get(id).is_none());
            let restricted = local.scope("restricted", vec![]).await.unwrap();
            let grant = CapabilityGrant::default();
            let guarded = restricted
                .context()
                .interfaces()
                .guarded(grant.clone())
                .unwrap();
            let context = restricted.context().with_interfaces(guarded);
            let child =
                local.scope_in(&context, "granted", vec![]).await.unwrap();
            grant.revoke();
            assert!(matches!(
                local.scope_in(&child.context(), "revoked", vec![]).await,
                Err(Error::CapabilityRevoked)
            ));
            child.close().await.unwrap();
            restricted.close().await.unwrap();
            app.request_shutdown();
            assert!(matches!(
                local.scope("cancelled", vec![]).await,
                Err(Error::Closed)
            ));
            parent.close().await.unwrap();
            foreign.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
