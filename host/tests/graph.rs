//! 图能力必须由宿主签发；撤销对现有Object和子授权立即生效
use composition_compat::ExportObject;
use composition_host::{
    Application,
    graph::{GraphAuthority, GraphControl, GraphControlClient, GraphFailure},
};

#[tokio::test]
async fn revocation_invalidates_existing_and_delegated_graph_objects() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner =
                app.scope_root("trusted-extension", vec![]).await.unwrap();
            let authority = GraphAuthority::new(app.clone());
            let issued =
                authority.approve_graph_control(owner.context()).unwrap();
            let root =
                GraphControlClient::new(issued.control.object, owner.context())
                    .unwrap();
            assert_eq!(root.inspect().await.unwrap().unwrap().revision, 0);
            let child = root.grant().await.unwrap().unwrap();
            let child =
                GraphControlClient::new(child.control.object, owner.context())
                    .unwrap();
            let unrelated =
                authority.approve_graph_control(owner.context()).unwrap();
            let denied = root.revoke(unrelated.id).await.unwrap();
            assert!(
                matches!(denied, Err(GraphFailure::InvalidOperation { .. })),
                "{denied:?}"
            );
            authority.revoke(issued.id).unwrap();
            assert_eq!(
                root.inspect().await.unwrap().unwrap_err(),
                GraphFailure::Revoked
            );
            assert_eq!(
                child.inspect().await.unwrap().unwrap_err(),
                GraphFailure::Revoked
            );
            let unrelated = GraphControlClient::new(
                unrelated.control.object,
                owner.context(),
            )
            .unwrap();
            assert_eq!(unrelated.inspect().await.unwrap().unwrap().revision, 1);
            drop(root);
            drop(child);
            drop(unrelated);
            drop(authority);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[test]
fn graph_protocol_is_structured_and_valid() {
    GraphControl::contract().validate().unwrap();
}

mod concurrent {
    use super::*;
    use composition_compat::{
        Data, GuestContext, ObjectRef, Result, Shape, Value,
        assembly::{AssemblyDefinition, AssemblyFactory},
        component_interface, language,
    };
    use std::{collections::BTreeMap, rc::Rc};
    use tokio::sync::Notify;

    struct SlowBackend {
        app: Application,
        owner: GuestContext,
        entered: Rc<Notify>,
        release: Rc<Notify>,
    }
    #[component_interface(
        namespace = "composition",
        name = "backend_template",
        version = 2
    )]
    impl SlowBackend {
        pub fn describe(&self) -> Result<language::Description> {
            Ok(language::Description {
                name: "probe".into(),
                limits: language::Limits::tool().required(),
                options: language::OptionsSchema::Record(BTreeMap::new()),
            })
        }
        pub async fn prepare(
            &self,
            _request: language::Prepare,
        ) -> Result<ObjectRef<language::FactoryInterface>> {
            self.entered.notify_one();
            self.release.notified().await;
            let factory = Rc::new(EmptyFactory)
                .export(&self.app.executor(), self.owner.clone())?;
            ObjectRef::new(factory)
        }
    }

    struct EmptyFactory;
    #[component_interface(
        namespace = "composition",
        name = "language_factory",
        version = 2
    )]
    impl EmptyFactory {
        pub fn instantiate(
            &self,
            _input: language::Instantiate,
        ) -> Result<Value> {
            Ok(Value::Null)
        }
    }

    #[tokio::test]
    async fn revoked_in_flight_prepare_cannot_publish_a_candidate() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let entered = Rc::new(Notify::new());
                let release = Rc::new(Notify::new());
                let (app_factory, entered_factory, release_factory) =
                    (app.clone(), entered.clone(), release.clone());
                app.provide(
                    language::contract("probe", 2),
                    move |owner, executor| {
                        let backend = Rc::new(SlowBackend {
                            app: app_factory.clone(),
                            owner: owner.clone(),
                            entered: entered_factory.clone(),
                            release: release_factory.clone(),
                        });
                        Box::pin(async move {
                            backend.export_owned(
                                &executor,
                                owner.core_owner(),
                                language::identity("probe", 2),
                            )
                        })
                    },
                )
                .await
                .unwrap();
                let owner =
                    app.scope_root("approved-extension", vec![]).await.unwrap();
                let authority = GraphAuthority::new(app.clone());
                let grant =
                    authority.approve_graph_control(owner.context()).unwrap();
                let graph = GraphControlClient::new(
                    grant.control.object,
                    owner.context(),
                )
                .unwrap();
                let definition = AssemblyDefinition {
                    name: "slow".into(),
                    factory: AssemblyFactory {
                        backend: "probe".into(),
                        version: 2,
                        source: String::new(),
                        backend_options: Data::Map(BTreeMap::new()),
                        limits: language::Limits::tool(),
                    },
                    input: Shape::Null,
                    types: BTreeMap::new(),
                    requires: vec![],
                    provides: vec![],
                    children: vec![],
                };
                assert_eq!(
                    graph.define(0, definition).await.unwrap().unwrap(),
                    1
                );
                let pending = tokio::task::spawn_local(async move {
                    graph.prepare(1, "slow".into(), Value::Null).await
                });
                entered.notified().await;
                authority.revoke(grant.id).unwrap();
                release.notify_one();
                assert_eq!(
                    pending.await.unwrap().unwrap(),
                    Err(GraphFailure::Revoked)
                );
                let fresh =
                    authority.approve_graph_control(owner.context()).unwrap();
                let fresh = GraphControlClient::new(
                    fresh.control.object,
                    owner.context(),
                )
                .unwrap();
                assert!(
                    fresh
                        .inspect()
                        .await
                        .unwrap()
                        .unwrap()
                        .candidates
                        .is_empty()
                );
                drop(fresh);
                drop(authority);
                owner.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }
}
