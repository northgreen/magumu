//! 专用 UI 域的线程隔离、身份、跨域权威恢复和真实 TLS 退出。
use composition_compat::{
    Error, ExportObject, Result, Value, component_interface,
};
use composition_host::{
    Application, ExecutionSettings, UiDomain, authority::Authority,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct ThreadExit {
    exited: Arc<AtomicBool>,
    code_released: Arc<AtomicBool>,
}
impl Drop for ThreadExit {
    fn drop(&mut self) {
        assert!(!self.code_released.load(Ordering::Acquire));
        self.exited.store(true, Ordering::Release);
    }
}
thread_local! {
    static EXIT: RefCell<Option<ThreadExit>> = const { RefCell::new(None) };
}
struct Code(Arc<AtomicBool>);
impl Drop for Code {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
struct Marker;
#[component_interface(
    namespace = "ui.domain.test",
    name = "marker",
    version = 1
)]
impl Marker {
    pub fn thread(&self) -> Result<String> {
        Ok(format!("{:?}", std::thread::current().id()))
    }
}

async fn app() -> Application {
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(ExecutionSettings {
        workers: 1,
        ..Default::default()
    })
    .await
    .unwrap();
    app
}
fn assert_send_clone<T: Send + Clone>() {}

struct ExecutionProbe {
    application: Application,
}
#[component_interface(
    namespace = "ui.domain.test",
    name = "execution_probe",
    version = 1
)]
impl ExecutionProbe {
    pub fn workers(&self) -> Result<u64> {
        Ok(self
            .application
            .workers()
            .map_or(0, |workers| workers.len()) as u64)
    }
    pub fn compute_closed(&self) -> Result<bool> {
        Ok(self.application.compute().status().closed)
    }
}

#[tokio::test]
async fn early_ui_view_reads_later_root_execution_configuration() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let ui = app.ui_domain().await.unwrap();
            assert!(app.workers().is_none());
            ui.run(|local| {
                Box::pin(async move {
                    assert!(local.workers().is_none());
                    let application = local.clone();
                    local
                        .provide(
                            ExecutionProbe::contract(),
                            move |owner, executor| {
                                let application = application.clone();
                                Box::pin(async move {
                                    Rc::new(ExecutionProbe { application })
                                        .export(&executor, owner)
                                })
                            },
                        )
                        .await?;
                    Ok(())
                })
            })
            .await
            .unwrap();
            let caller = app
                .scope(
                    "early.probe",
                    vec![ExecutionProbe::interface_id().key()],
                )
                .await
                .unwrap();
            let probe = ExecutionProbeClient::new(
                caller
                    .require(&ExecutionProbe::interface_id().key())
                    .await
                    .unwrap(),
                caller.context(),
            )
            .unwrap();
            assert_eq!(probe.workers().await.unwrap(), 0);
            assert!(!probe.compute_closed().await.unwrap());
            app.configure_execution(ExecutionSettings {
                workers: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            assert_eq!(probe.workers().await.unwrap(), 1);
            assert!(!probe.compute_closed().await.unwrap());
            app.compute().close().await.unwrap();
            assert!(probe.compute_closed().await.unwrap());
            caller.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn ui_identity_heartbeat_and_join_are_independent_of_backend() {
    assert_send_clone::<UiDomain>();
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let ui = app.ui_domain().await.unwrap();
            assert!(ui.belongs_to(&app));
            assert_ne!(ui.thread_id(), std::thread::current().id());
            let workers = app.workers().unwrap();
            assert_eq!(workers.len(), 1);
            assert_ne!(ui.thread_id(), workers[0].thread_id());
            assert_eq!(
                ui.thread_id(),
                app.ui_domain().await.unwrap().thread_id()
            );
            let exited = Arc::new(AtomicBool::new(false));
            let code_released = Arc::new(AtomicBool::new(false));
            app.retain_execution_code(Code(code_released.clone()))
                .await
                .unwrap();
            let observed_exit = exited.clone();
            let observed_code = code_released.clone();
            let expected = app.execution_handle().unwrap();
            let expected_id = app.instance_id().to_owned();
            let expected_time = app.started_at();
            let (pulse, heartbeat) = std::sync::mpsc::sync_channel(1);
            let (start, wait) = tokio::sync::oneshot::channel();
            ui.run(move |local| {
                Box::pin(async move {
                    assert!(local.execution_handle()?.same_instance(&expected));
                    assert!(local.same_instance(&local.clone()));
                    assert_eq!(local.instance_id(), expected_id);
                    assert_eq!(local.started_at(), expected_time);
                    assert_eq!(local.workers().unwrap().len(), 1);
                    assert!(matches!(
                        local.shutdown().await,
                        Err(Error::InvalidOperation(_))
                    ));
                    assert!(matches!(
                        local
                            .configure_execution(ExecutionSettings::default())
                            .await,
                        Err(Error::InvalidOperation(_))
                    ));
                    assert!(matches!(
                        local.ui_domain().await,
                        Err(Error::InvalidOperation(_))
                    ));
                    EXIT.with(|slot| {
                        *slot.borrow_mut() = Some(ThreadExit {
                            exited: observed_exit,
                            code_released: observed_code,
                        })
                    });
                    // 原生局部状态与定时唤醒均在 UI LocalSet；后台根随后同步等待。
                    let state = Rc::new(Cell::new(0));
                    tokio::task::spawn_local(async move {
                        wait.await.unwrap();
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        state.set(state.get() + 1);
                        pulse.send(state.get()).unwrap();
                    });
                    Ok(())
                })
            })
            .await
            .unwrap();
            start.send(()).unwrap();
            // 此处占用后台根线程。UI 心跳必须在该同步闸门释放前抵达。
            assert_eq!(
                heartbeat.recv_timeout(Duration::from_secs(2)).unwrap(),
                1
            );
            assert!(!exited.load(Ordering::Acquire));
            app.shutdown().await.unwrap();
            assert!(exited.load(Ordering::Acquire));
            assert!(code_released.load(Ordering::Acquire));
            assert!(matches!(
                ui.run(|_| Box::pin(async { Ok(()) })).await,
                Err(Error::Closed)
            ));
        })
        .await;
}

async fn install(app: &Application, name: &str) -> composition_compat::Object {
    let stable = app
        .scope_root(format!("stable.{name}"), vec![])
        .await
        .unwrap();
    let interface = if name == "backend" {
        composition_compat::InterfaceId {
            namespace: "ui.domain.test".into(),
            name: "backend_marker".into(),
            major: 1,
        }
    } else {
        Marker::interface_id()
    };
    let source = Rc::new(Marker)
        .export_owned(&app.executor(), stable.context().core_owner(), interface)
        .unwrap();
    let retained = stable.clone();
    let owner_thread = std::thread::current().id();
    let authority = Authority::new(vec![source], move |_| {
        let retained = retained.clone();
        Box::pin(async move {
            let _retained = retained;
            assert_eq!(std::thread::current().id(), owner_thread);
            Ok(Value::Null)
        })
    })
    .unwrap();
    authority
        .install_facade(app, &stable.context(), name, vec![])
        .await
        .unwrap();
    // 快照实现持有稳定作用域，应用根退役时连同真实导出一起回收。
    app.authority_source(name).unwrap()
}

#[tokio::test]
async fn authority_recovery_returns_to_its_original_domain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let ui = app.ui_domain().await.unwrap();
            let backend_source = install(&app, "backend").await;
            let backend_thread = format!("{:?}", std::thread::current().id());
            let ui_source = ui
                .run(move |local| {
                    Box::pin(async move {
                        assert!(
                            local
                                .authority_source("backend")?
                                .shares_origin(&backend_source)
                        );
                        assert_eq!(
                            local.recover_authority("backend").await?.revision,
                            1
                        );
                        Ok(install(&local, "desktop").await)
                    })
                })
                .await
                .unwrap();
            assert!(
                app.authority_source("desktop")
                    .unwrap()
                    .shares_origin(&ui_source)
            );
            assert_eq!(
                app.recover_authority("desktop").await.unwrap().revision,
                1
            );
            let caller = app
                .scope("desktop.consumer", vec![Marker::interface_id().key()])
                .await
                .unwrap();
            let object =
                caller.require(&Marker::interface_id().key()).await.unwrap();
            assert_eq!(
                MarkerClient::new(object, caller.context())
                    .unwrap()
                    .thread()
                    .await
                    .unwrap(),
                format!("{:?}", ui.thread_id())
            );
            caller.close().await.unwrap();
            assert_ne!(backend_thread, format!("{:?}", ui.thread_id()));
            app.shutdown().await.unwrap();
            assert!(matches!(
                app.authority_source("desktop"),
                Err(Error::InvalidOperation(_))
            ));
        })
        .await;
}

/// 快照闭包持有探针，观察最后一个权威强引用的真实释放。
async fn guarded_authority(
    app: &Application,
) -> (
    Authority,
    composition_host::Scope,
    composition_compat::CapabilityGrant,
    Rc<()>,
) {
    let stable = app.scope_root("recovery.stable", vec![]).await.unwrap();
    let grant = composition_compat::CapabilityGrant::default();
    let interfaces = stable
        .context()
        .interfaces()
        .guarded(grant.clone())
        .unwrap();
    let owner = stable.context().with_interfaces(interfaces);
    let source = Rc::new(Marker)
        .export_owned(
            &app.executor(),
            owner.core_owner(),
            Marker::interface_id(),
        )
        .unwrap();
    let lifetime = Rc::new(());
    let retained = lifetime.clone();
    let authority = Authority::new(vec![source], move |_| {
        let retained = retained.clone();
        Box::pin(async move {
            let _retained = retained;
            Ok(Value::Null)
        })
    })
    .unwrap();
    authority
        .install_facade(app, &owner, "recovery", vec![])
        .await
        .unwrap();
    (authority, stable, grant, lifetime)
}

#[tokio::test]
async fn queued_authority_recovery_preserves_closed_after_last_owner_drops() {
    use std::{future::Future, task::Poll};
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let ui = app.ui_domain().await.unwrap();
            let (authority, stable, _grant, lifetime) =
                guarded_authority(&app).await;
            let facade = app
                .provider(&Marker::interface_id().key())
                .await
                .unwrap()
                .unwrap();
            app.retire(facade.fiber).await.unwrap();
            // 排空旧门面端点的释放命令，只保留显式 authority 强引用。
            stable
                .context()
                .execute(app.executor().dispatcher(), |_| {
                    Box::pin(async {
                        Ok(composition_compat::Effect::read(Value::Null))
                    })
                })
                .await
                .unwrap();
            assert_eq!(Rc::strong_count(&lifetime), 2);
            let (ready, entered) = tokio::sync::oneshot::channel();
            let (start, wait) = tokio::sync::oneshot::channel();
            let (polled, queued) = std::sync::mpsc::sync_channel(1);
            let (release, resume) = tokio::sync::oneshot::channel();
            let task = tokio::task::spawn_local(async move {
                ui.run(move |local| {
                    Box::pin(async move {
                        ready.send(()).unwrap();
                        wait.await.unwrap();
                        let recovery = local.recover_authority("recovery");
                        tokio::pin!(recovery);
                        std::future::poll_fn(|cx| {
                            assert!(recovery.as_mut().poll(cx).is_pending());
                            Poll::Ready(())
                        })
                        .await;
                        polled.send(()).unwrap();
                        resume.await.unwrap();
                        recovery.await
                    })
                })
                .await
            });
            entered.await.unwrap();
            start.send(()).unwrap();
            // 同步闸门占住权威原域，确保登记存活检查先于最后强引用释放。
            queued.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(Rc::strong_count(&lifetime), 2);
            drop(authority);
            assert_eq!(Rc::strong_count(&lifetime), 1);
            release.send(()).unwrap();
            assert!(matches!(task.await.unwrap(), Err(Error::Closed)));
            stable.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn cross_domain_authority_recovery_preserves_internal_revocation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let ui = app.ui_domain().await.unwrap();
            let (authority, stable, grant, lifetime) =
                guarded_authority(&app).await;
            grant.revoke();
            let result = ui
                .run(|local| {
                    Box::pin(async move {
                        local.recover_authority("recovery").await
                    })
                })
                .await;
            assert!(matches!(result, Err(Error::CapabilityRevoked)));
            assert_eq!(Rc::strong_count(&lifetime), 2);
            stable.close().await.unwrap();
            drop(authority);
            app.shutdown().await.unwrap();
            assert_eq!(Rc::strong_count(&lifetime), 1);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn foreign_parent_revocation_and_factory_errors_keep_their_types() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let foreign = Application::new();
            foreign.start().await.unwrap();
            let foreign_parent =
                foreign.scope_root("foreign", vec![]).await.unwrap();
            let ui = app.ui_domain().await.unwrap();
            assert!(!ui.belongs_to(&foreign));
            let parent = foreign_parent.context();
            ui.run(move |local| {
                Box::pin(async move {
                    assert!(matches!(
                        local.scope_in(&parent, "foreign", vec![]).await,
                        Err(Error::InvalidDefinition(_))
                    ));
                    let scope = local.scope_root("restricted", vec![]).await?;
                    let grant = composition_compat::CapabilityGrant::default();
                    let interfaces =
                        scope.context().interfaces().guarded(grant.clone())?;
                    let parent = scope.context().with_interfaces(interfaces);
                    grant.revoke();
                    assert!(matches!(
                        local.scope_in(&parent, "revoked", vec![]).await,
                        Err(Error::CapabilityRevoked)
                    ));
                    scope.close().await
                })
            })
            .await
            .unwrap();
            let error = ui
                .run::<_, ()>(|_| {
                    Box::pin(async {
                        Err(Error::RevisionConflict {
                            expected: 7,
                            actual: 8,
                        })
                    })
                })
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                Error::RevisionConflict {
                    expected: 7,
                    actual: 8
                }
            ));
            foreign_parent.close().await.unwrap();
            foreign.shutdown().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelled_domain_observer_leaves_creation_owned_by_application() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let observer = app.clone();
            let task =
                tokio::task::spawn_local(
                    async move { observer.ui_domain().await },
                );
            tokio::task::yield_now().await;
            task.abort();
            let ui = app.ui_domain().await.unwrap();
            assert_ne!(ui.thread_id(), app.workers().unwrap()[0].thread_id());
            ui.run(|_| Box::pin(async { Ok(()) })).await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelled_run_observer_leaves_accepted_factory_owned_by_core() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = app().await;
            let ui = app.ui_domain().await.unwrap();
            let (started, entered) = tokio::sync::oneshot::channel();
            let (release, wait) = tokio::sync::oneshot::channel();
            let (finished, completed) = tokio::sync::oneshot::channel();
            let task = tokio::task::spawn_local(async move {
                ui.run(move |_| {
                    Box::pin(async move {
                        let local = Rc::new(Cell::new(0));
                        started.send(()).unwrap();
                        wait.await.unwrap();
                        local.set(1);
                        finished.send(local.get()).unwrap();
                        Ok(())
                    })
                })
                .await
            });
            entered.await.unwrap();
            task.abort();
            release.send(()).unwrap();
            assert_eq!(completed.await.unwrap(), 1);
            app.shutdown().await.unwrap();
        })
        .await;
}
