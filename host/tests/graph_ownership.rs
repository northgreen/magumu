//! 图替换必须保持全局槽身份，并按真实装配所有权回收无导出祖先
use composition_compat::{
    ComponentValue, Contract, Data, Effect, InterfaceId, Method, Object, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory, AssemblyInstance},
    language,
};
use composition_host::{
    Application,
    graph::{GraphAuthority, GraphControlClient},
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

#[derive(Clone, Default)]
struct Resources {
    live: Rc<Cell<usize>>,
    initialized: Rc<Cell<usize>>,
    undone: Rc<Cell<usize>>,
    tasks: Rc<Cell<usize>>,
}
fn contract(name: &str) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ownership".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "get".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    }
}
fn node(name: &str, exports: &[&str], children: Vec<AssemblyDefinition>) -> AssemblyDefinition {
    AssemblyDefinition {
        name: name.into(),
        factory: AssemblyFactory {
            backend: "ownership".into(),
            version: 2,
            source: exports.join(","),
            backend_options: Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        },
        input: Shape::Null,
        types: BTreeMap::new(),
        requires: vec![],
        provides: exports.iter().map(|name| contract(name)).collect(),
        children: children
            .into_iter()
            .map(|definition| AssemblyInstance {
                definition: Box::new(definition),
                inputs: Value::Null,
            })
            .collect(),
    }
}
async fn install_backend(app: &Application, resources: Resources) {
    let application = app.clone();
    app.provide(
        language::contract("ownership", 2),
        move |owner, executor| {
            let (app, resources) = (application.clone(), resources.clone());
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner.clone(),
                    language::contract("ownership", 2),
                    move |_, method, args| {
                        let (app, owner, resources) =
                            (app.clone(), owner.clone(), resources.clone());
                        Box::pin(async move {
                            if method == "describe" {
                                return Ok(Effect::read(
                                    language::Description {
                                        name: "ownership".into(),
                                        limits: language::Limits::tool().required(),
                                        options: language::OptionsSchema::Record(BTreeMap::new()),
                                    }
                                    .into_value()?,
                                ));
                            }
                            let request = language::Prepare::from_value(args[0].clone())?;
                            let factory = Object::export(
                                &app.executor(),
                                owner,
                                language::factory_contract(),
                                move |caller, _, _| {
                                    let (app, resources, source) =
                                        (app.clone(), resources.clone(), request.source.clone());
                                    Box::pin(async move {
                                        acquire(&app, &caller, resources).await?;
                                        let objects = source
                                            .split(',')
                                            .filter(|name| !name.is_empty())
                                            .map(|name| {
                                                Object::export(
                                                    &app.executor(),
                                                    caller.clone(),
                                                    contract(name),
                                                    |_, _, _| {
                                                        Box::pin(async {
                                                            Ok(Effect::read(Value::String(
                                                                "ok".into(),
                                                            )))
                                                        })
                                                    },
                                                )
                                                .map(Value::Object)
                                            })
                                            .collect::<composition_compat::Result<Vec<_>>>()?;
                                        Ok(Effect::read(if objects.is_empty() {
                                            Value::Null
                                        } else {
                                            Value::List(objects)
                                        }))
                                    })
                                },
                            )?;
                            Ok(Effect::read(Value::Object(factory)))
                        })
                    },
                )
            })
        },
    )
    .await
    .unwrap();
}
async fn acquire(
    app: &Application,
    owner: &composition_compat::GuestContext,
    resources: Resources,
) -> composition_compat::Result<()> {
    let endpoint = app.executor().endpoint(move |_, _| {
        let resources = resources.clone();
        Box::pin(async move {
            resources.live.set(resources.live.get() + 1);
            resources.initialized.set(resources.initialized.get() + 1);
            resources.tasks.set(resources.tasks.get() + 1);
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let tasks = resources.tasks.clone();
            let task = tokio::task::spawn_local(async move {
                let _ = stopped.await;
                tasks.set(tasks.get() - 1);
            });
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| {
                    Box::pin(async move {
                        // 跨异步边界完成真实undo，不以提交dispose冒充清理完成
                        let _ = stop.send(());
                        task.await.expect("owned initialization task must drain");
                        resources.live.set(resources.live.get() - 1);
                        resources.undone.set(resources.undone.get() + 1);
                        Ok(())
                    })
                }),
            ))
        })
    })?;
    owner.invoke(endpoint, Value::Null).await?;
    Ok(())
}
async fn control(
    app: &Application,
) -> (GraphAuthority, composition_host::Scope, GraphControlClient) {
    let authority = GraphAuthority::new(app.clone());
    let scope = app.scope_root("graph-owner", vec![]).await.unwrap();
    let grant = authority.approve_graph_control(scope.context()).unwrap();
    let graph = GraphControlClient::new(grant.control.object, scope.context()).unwrap();
    (authority, scope, graph)
}
async fn candidate(graph: &GraphControlClient, definition: AssemblyDefinition) -> (u64, u64) {
    let revision = graph.inspect().await.unwrap().unwrap().revision;
    let name = definition.name.clone();
    let revision = graph.define(revision, definition).await.unwrap().unwrap();
    let candidate = graph
        .prepare(revision, name, Value::Null)
        .await
        .unwrap()
        .unwrap();
    (revision, candidate)
}
async fn drain(app: &Application, removed: &[composition_core::FiberId]) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let snapshot = app.status().await.unwrap();
            if removed.iter().all(|id| snapshot.get(*id).is_none()) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("old assembly roots and async undo must finish");
}

#[tokio::test]
async fn new_child_contract_is_globally_callable_and_replaceable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            install_backend(&app, Resources::default()).await;
            let (_authority, owner, graph) = control(&app).await;
            let tree = node("shell", &[], vec![node("child", &["fresh"], vec![])]);
            let (revision, pending) = candidate(&graph, tree.clone()).await;
            graph.mount(revision, pending).await.unwrap().unwrap();
            assert!(
                app.provider("ownership.fresh/v1").await.unwrap().is_some(),
                "mounted unknown child must use the application service slot"
            );
            let caller = app
                .scope_root("reader", vec!["ownership.fresh/v1".into()])
                .await
                .unwrap();
            let service = caller.require("ownership.fresh/v1").await.unwrap();
            assert!(
                matches!(service.invoke(&caller.context(), "get", vec![]).await.unwrap(),
            Value::String(value) if value == "ok")
            );
            caller.close().await.unwrap();
            let (revision, pending) = candidate(&graph, tree).await;
            graph.replace(revision, pending).await.unwrap().unwrap();
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn empty_ancestors_async_undo_and_repeated_replacement_do_not_accumulate() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let resources = Resources::default();
            install_backend(&app, resources.clone()).await;
            // 单独预声明，以免槽身份缺陷遮蔽所有权缺陷
            app.interfaces()
                .declare_contract(contract("stable"))
                .unwrap();
            let (_authority, owner, graph) = control(&app).await;
            let tree = node(
                "shell",
                &[],
                vec![node("middle", &[], vec![node("leaf", &["stable"], vec![])])],
            );
            let (revision, pending) = candidate(&graph, tree.clone()).await;
            graph.mount(revision, pending).await.unwrap().unwrap();
            let baseline = app.status().await.unwrap().fibers.len();
            let endpoints = app.executor().live_endpoints();
            for round in 1..=4 {
                let old_roots = app
                    .status()
                    .await
                    .unwrap()
                    .fibers
                    .iter()
                    .filter(|status| status.name == "shell" || status.name == "middle")
                    .map(|status| status.id)
                    .collect::<Vec<_>>();
                let (revision, pending) = candidate(&graph, tree.clone()).await;
                graph.replace(revision, pending).await.unwrap().unwrap();
                assert_eq!(
                    graph.inspect().await.unwrap().unwrap().instances.len(),
                    1,
                    "complete replacement must remove the previous instance record"
                );
                drain(&app, &old_roots).await;
                assert_eq!(resources.live.get(), 3);
                assert_eq!(resources.tasks.get(), 3);
                assert_eq!(resources.initialized.get(), 3 * (round + 1));
                assert_eq!(resources.undone.get(), 3 * round);
                assert_eq!(app.status().await.unwrap().fibers.len(), baseline);
                assert_eq!(app.executor().live_endpoints(), endpoints);
            }
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(resources.live.get(), 0);
            assert_eq!(resources.tasks.get(), 0);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn partial_replacement_preserves_sibling_and_retires_shell_when_last_export_moves() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let resources = Resources::default();
            install_backend(&app, resources.clone()).await;
            for name in ["left", "right"] {
                app.interfaces().declare_contract(contract(name)).unwrap();
            }
            let (_authority, owner, graph) = control(&app).await;
            let tree = node(
                "shell",
                &[],
                vec![node(
                    "middle",
                    &[],
                    vec![
                        node("left", &["left"], vec![]),
                        node("right", &["right"], vec![]),
                    ],
                )],
            );
            let (revision, pending) = candidate(&graph, tree).await;
            let old_instance = graph.mount(revision, pending).await.unwrap().unwrap();
            let snapshot = app.status().await.unwrap();
            let shell = snapshot
                .fibers
                .iter()
                .find(|status| status.name == "shell")
                .unwrap()
                .id;
            let right = app.provider("ownership.right/v1").await.unwrap();
            let left = app.provider("ownership.left/v1").await.unwrap().unwrap();
            let (revision, pending) = candidate(&graph, node("new-left", &["left"], vec![])).await;
            graph.replace(revision, pending).await.unwrap().unwrap();
            drain(&app, &[left.fiber]).await;
            assert!(!app.status().await.unwrap().get(shell).unwrap().retired);
            assert_eq!(app.provider("ownership.right/v1").await.unwrap(), right);
            assert!(
                graph
                    .inspect()
                    .await
                    .unwrap()
                    .unwrap()
                    .instances
                    .contains(&old_instance)
            );
            let caller = app
                .scope_root("sibling-reader", vec!["ownership.right/v1".into()])
                .await
                .unwrap();
            let sibling = caller.require("ownership.right/v1").await.unwrap();
            assert!(matches!(
                sibling
                    .invoke(&caller.context(), "get", vec![])
                    .await
                    .unwrap(),
                Value::String(_)
            ));
            caller.close().await.unwrap();
            let (revision, pending) =
                candidate(&graph, node("new-right", &["right"], vec![])).await;
            graph.replace(revision, pending).await.unwrap().unwrap();
            assert!(
                !graph
                    .inspect()
                    .await
                    .unwrap()
                    .unwrap()
                    .instances
                    .contains(&old_instance)
            );
            drain(&app, &[shell]).await;
            assert_eq!(resources.live.get(), 2);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(resources.live.get(), 0);
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn replacing_a_service_ancestor_cannot_destroy_an_unselected_child() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            install_backend(&app, Resources::default()).await;
            for name in ["parent", "child"] {
                app.interfaces().declare_contract(contract(name)).unwrap();
            }
            let (_authority, owner, graph) = control(&app).await;
            let tree = node(
                "parent",
                &["parent"],
                vec![node("child", &["child"], vec![])],
            );
            let (revision, pending) = candidate(&graph, tree).await;
            let instance = graph.mount(revision, pending).await.unwrap().unwrap();
            let parent = app.provider("ownership.parent/v1").await.unwrap();
            let child = app.provider("ownership.child/v1").await.unwrap();
            let (revision, pending) =
                candidate(&graph, node("new-parent", &["parent"], vec![])).await;
            let reply = graph.replace(revision, pending).await.unwrap();
            assert!(
                matches!(
                    reply,
                    Err(composition_host::graph::GraphFailure::InvalidOperation { .. })
                ),
                "partial ancestor retirement must be explicitly rejected: {reply:?}"
            );
            assert_eq!(app.provider("ownership.parent/v1").await.unwrap(), parent);
            assert_eq!(app.provider("ownership.child/v1").await.unwrap(), child);
            assert!(
                graph
                    .inspect()
                    .await
                    .unwrap()
                    .unwrap()
                    .instances
                    .contains(&instance)
            );
            graph.discard(pending).await.unwrap().unwrap();
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
