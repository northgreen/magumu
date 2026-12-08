//! 显式组件放置沿原服务图调用，创建、方法和析构均在声明工作域。
use composition_compat::{ExportObject, Result, component_interface};
use composition_host::{Application, ExecutionSettings};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::ThreadId;

struct Marker {
    owner: ThreadId,
    dropped: Arc<AtomicBool>,
}
#[component_interface(
    namespace = "placement.test",
    name = "marker",
    version = 1
)]
impl Marker {
    pub fn thread(&self) -> Result<String> {
        assert_eq!(std::thread::current().id(), self.owner);
        Ok(format!("{:?}", self.owner))
    }
}
impl Drop for Marker {
    fn drop(&mut self) {
        assert_eq!(std::thread::current().id(), self.owner);
        self.dropped.store(true, Ordering::Release);
    }
}

struct Dependency;
#[component_interface(
    namespace = "placement.test",
    name = "dependency",
    version = 1
)]
impl Dependency {
    pub fn ready(&self) -> Result<bool> {
        Ok(true)
    }
}

async fn provide_dependency(app: &Application) -> composition_host::Service {
    app.provide(Dependency::contract(), |owner, executor| {
        Box::pin(async move { Rc::new(Dependency).export(&executor, owner) })
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn dependency_replacement_rebuilds_service_in_original_worker() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            app.configure_execution(ExecutionSettings {
                workers: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            let domain = app.workers().unwrap().remove(0);
            let expected = domain.thread_id();
            let dependency = provide_dependency(&app).await;
            let versions = Arc::new(AtomicUsize::new(0));
            let factory_versions = versions.clone();
            let dropped = Arc::new(AtomicBool::new(false));
            let observed = dropped.clone();
            let service = app
                .provide_on(
                    &domain,
                    Marker::contract(),
                    vec![Dependency::interface_id().key()],
                    move |owner, executor| {
                        let dropped = observed.clone();
                        let versions = factory_versions.clone();
                        Box::pin(async move {
                            assert_eq!(std::thread::current().id(), expected);
                            let object = owner
                                .require_object(
                                    &Dependency::interface_id().key(),
                                )
                                .await?;
                            assert!(
                                DependencyClient::new(object, owner.clone())?
                                    .ready()
                                    .await?
                            );
                            versions.fetch_add(1, Ordering::AcqRel);
                            Rc::new(Marker {
                                owner: expected,
                                dropped,
                            })
                            .export(&executor, owner)
                        })
                    },
                )
                .await
                .unwrap();
            assert_eq!(versions.load(Ordering::Acquire), 1);
            dependency.retire().await.unwrap();
            assert!(dropped.load(Ordering::Acquire));
            let replacement = provide_dependency(&app).await;
            let scope = app
                .scope("rebound.consumer", vec![Marker::interface_id().key()])
                .await
                .unwrap();
            assert_eq!(versions.load(Ordering::Acquire), 2);
            let object =
                scope.require(&Marker::interface_id().key()).await.unwrap();
            let client = MarkerClient::new(object, scope.context()).unwrap();
            assert_eq!(client.thread().await.unwrap(), format!("{expected:?}"));
            drop(client);
            scope.close().await.unwrap();
            service.retire().await.unwrap();
            replacement.retire().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn placed_service_uses_original_graph_and_releases_on_owner_thread() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            app.configure_execution(ExecutionSettings {
                workers: 1,
                ..Default::default()
            })
            .await
            .unwrap();
            let domain = app.workers().unwrap().remove(0);
            let expected = domain.thread_id();
            let dropped = Arc::new(AtomicBool::new(false));
            let observed = dropped.clone();
            let service = app
                .provide_on(
                    &domain,
                    Marker::contract(),
                    vec![],
                    move |owner, executor| {
                        let dropped = observed.clone();
                        Box::pin(async move {
                            assert_eq!(std::thread::current().id(), expected);
                            Rc::new(Marker {
                                owner: expected,
                                dropped,
                            })
                            .export(&executor, owner)
                        })
                    },
                )
                .await
                .unwrap();
            let caller = app
                .scope("placed.consumer", vec![Marker::interface_id().key()])
                .await
                .unwrap();
            let object =
                caller.require(&Marker::interface_id().key()).await.unwrap();
            let client = MarkerClient::new(object, caller.context()).unwrap();
            assert_eq!(client.thread().await.unwrap(), format!("{expected:?}"));
            drop(client);
            caller.close().await.unwrap();
            service.retire().await.unwrap();
            assert!(dropped.load(Ordering::Acquire));
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn domain_from_another_application_is_rejected_before_factory() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = Application::new();
            let second = Application::new();
            first.start().await.unwrap();
            second.start().await.unwrap();
            first
                .configure_execution(ExecutionSettings {
                    workers: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            second
                .configure_execution(ExecutionSettings {
                    workers: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            let domain = first.workers().unwrap().remove(0);
            let error = second
                .provide_on(&domain, Marker::contract(), vec![], |_, _| {
                    panic!("异应用执行域必须在工厂前拒绝")
                })
                .await
                .err()
                .unwrap();
            assert!(matches!(
                error,
                composition_compat::Error::InvalidDefinition(_)
            ));
            second.shutdown().await.unwrap();
            first.shutdown().await.unwrap();
        })
        .await;
}
