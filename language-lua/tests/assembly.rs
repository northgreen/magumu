//! 宿主不链接解释器；测试进程启动后才构建Backend，图内对象和状态均在动态VM中
use composition_compat::{
    ComponentValue, Contract, Error, InterfaceId, Method, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory, AssemblyInstance},
    language,
};
use composition_core::FiberState;
use composition_host::Application;
use composition_host::graph::{
    GraphAuthority, GraphControl, GraphControlClient, GraphFailure,
};
use std::collections::BTreeMap;
#[path = "../../test-support/language.rs"]
mod runtime;

fn contract(name: &str) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "assembly".into(),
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

fn definition(
    name: &str,
    source: &str,
    provides: Vec<Contract>,
) -> AssemblyDefinition {
    AssemblyDefinition {
        name: name.into(),
        factory: AssemblyFactory {
            backend: "lua".into(),
            version: 2,
            source: source.into(),
            backend_options: composition_compat::Data::Map(BTreeMap::new()),
            limits: language::Limits::tool(),
        },
        input: Shape::String,
        types: BTreeMap::new(),
        requires: vec![],
        provides,
        children: vec![],
    }
}

fn child(name: &str, children: Vec<AssemblyInstance>) -> AssemblyInstance {
    let service = contract(name);
    let source = format!(
        r#"return function(ctx,input)
        return ctx:object(ctx:describe('{}'), {{
            get=function() return input end
        }})
    end"#,
        service.interface.key()
    );
    let mut definition = definition(name, &source, vec![service]);
    definition.children = children;
    AssemblyInstance {
        definition: Box::new(definition),
        inputs: Value::String(format!("input-{name}")),
    }
}

#[tokio::test]
async fn frozen_graph_publishes_shared_owner_inputs_and_real_grandchildren() {
    tokio::task::LocalSet::new().run_until(check_graph()).await;
}

async fn check_graph() {
    use sha2::Digest;
    let executable = std::env::current_exe().unwrap();
    let original_hash =
        sha2::Sha256::digest(std::fs::read(&executable).unwrap());
    let app = Application::new();
    runtime::install(&app).await;
    let source = r#"return function(ctx,input)
        local count=0
        local read=ctx:object(ctx:describe('assembly.read/v1'), {
            get=function() return input..':'..count end
        })
        local write=ctx:object(ctx:describe('assembly.write/v1'), {
            get=function() count=count+1; return input..':'..count end
        })
        return {read,write}
    end"#;
    let mut definition =
        definition("root", source, vec![contract("read"), contract("write")]);
    definition.children =
        vec![child("child", vec![child("grandchild", vec![])])];
    let prepared = app
        .prepare_assembly(definition, Value::String("root-input".into()))
        .await
        .unwrap();
    // 整棵图已prepare：撤销发现入口后仍可创建孙组件，不再发现新工厂
    let backend = app
        .provider(&language::identity("lua", 2).key())
        .await
        .unwrap()
        .unwrap();
    app.retire(backend.fiber).await.unwrap();
    let parent = app.scope_root("assembly-parent", vec![]).await.unwrap();
    let installed = prepared
        .install_in(&app, &parent.context(), app.interfaces())
        .await
        .unwrap();
    let read = app.provider("assembly.read/v1").await.unwrap().unwrap();
    let write = app.provider("assembly.write/v1").await.unwrap().unwrap();
    assert_eq!(read, write);
    assert_eq!(read.fiber, installed.component);
    let caller = app
        .scope_root(
            "assembly-caller",
            vec![
                "assembly.read/v1".into(),
                "assembly.write/v1".into(),
                "assembly.grandchild/v1".into(),
            ],
        )
        .await
        .unwrap();
    let snapshot = app.status().await.unwrap();
    let child = snapshot
        .fibers
        .iter()
        .find(|status| status.name == "child")
        .unwrap();
    let grandchild = snapshot
        .fibers
        .iter()
        .find(|status| status.name == "grandchild")
        .unwrap();
    assert_eq!(child.parent, Some(installed.component));
    assert_eq!(grandchild.parent, Some(child.id));
    assert_eq!(grandchild.state, FiberState::Active);
    let reader = caller.require("assembly.read/v1").await.unwrap();
    let writer = caller.require("assembly.write/v1").await.unwrap();
    assert_eq!(
        String::from_value(
            writer
                .invoke(&caller.context(), "get", vec![])
                .await
                .unwrap()
        )
        .unwrap(),
        "root-input:1"
    );
    assert_eq!(
        String::from_value(
            reader
                .invoke(&caller.context(), "get", vec![])
                .await
                .unwrap()
        )
        .unwrap(),
        "root-input:1"
    );
    let grandchild = caller.require("assembly.grandchild/v1").await.unwrap();
    assert_eq!(
        String::from_value(
            grandchild
                .invoke(&caller.context(), "get", vec![])
                .await
                .unwrap()
        )
        .unwrap(),
        "input-grandchild"
    );
    caller.close().await.unwrap();
    installed.retire().await.unwrap();
    let observer = app.scope_root("observer", vec![]).await.unwrap();
    assert!(
        reader
            .invoke(&observer.context(), "get", vec![])
            .await
            .is_err()
    );
    observer.close().await.unwrap();
    parent.close().await.unwrap();
    drop(prepared);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
    assert_eq!(
        original_hash,
        sha2::Sha256::digest(std::fs::read(executable).unwrap())
    );
}

#[tokio::test]
async fn bad_inputs_and_incomplete_exports_do_not_become_discoverable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let definition = definition(
                "bad",
                "return function() return nil end",
                vec![contract("bad")],
            );
            let error = app
                .prepare_assembly(definition.clone(), Value::Bool(true))
                .await;
            assert!(matches!(error, Err(Error::InvalidValue { .. })));
            assert!(app.interfaces().describe("assembly.bad/v1").is_err());
            let graph = app
                .prepare_assembly(definition, Value::String("input".into()))
                .await
                .unwrap();
            let assembly = graph.assembly(&app, app.interfaces()).unwrap();
            let parent = app.scope_root("parent", vec![]).await.unwrap();
            assert!(
                app.install_prepared_in(&parent.context(), assembly)
                    .await
                    .is_err()
            );
            assert!(app.provider("assembly.bad/v1").await.unwrap().is_none());
            parent.close().await.unwrap();
            drop(graph);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn explicitly_trusted_graph_can_define_product_names_and_reject_stale_candidates()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let owner =
                app.scope_root("approved-extension", vec![]).await.unwrap();
            let authority = GraphAuthority::new(app.clone());
            let issued =
                authority.approve_graph_control(owner.context()).unwrap();
            let graph =
                GraphControlClient::new(issued.control.object, owner.context())
                    .unwrap();
            let mut service = contract("new_authority");
            service.interface.namespace = "app".into();
            let definition = definition(
                "trusted",
                r#"return function(ctx,input)
            return ctx:object(ctx:describe('app.new_authority/v1'), {
                get=function() return input end
            })
        end"#,
                vec![service],
            );
            assert_eq!(
                graph.define(0, definition.clone()).await.unwrap().unwrap(),
                1
            );
            let stale = graph
                .prepare(1, "trusted".into(), Value::String("stale".into()))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(graph.define(1, definition).await.unwrap().unwrap(), 2);
            assert!(matches!(
                graph.mount(2, stale).await.unwrap(),
                Err(GraphFailure::RevisionConflict { .. })
            ));
            assert!(
                app.provider("app.new_authority/v1")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(app.interfaces().describe("app.new_authority/v1").is_err());
            let candidate = graph
                .prepare(2, "trusted".into(), Value::String("approved".into()))
                .await
                .unwrap()
                .unwrap();
            let difference =
                graph.difference(candidate).await.unwrap().unwrap();
            assert_eq!(difference.provides, ["app.new_authority/v1"]);
            assert!(difference.existing_providers.is_empty());
            let instance = graph.mount(2, candidate).await.unwrap().unwrap();
            let caller = app
                .scope_root(
                    "product-caller",
                    vec!["app.new_authority/v1".into()],
                )
                .await
                .unwrap();
            let object = caller.require("app.new_authority/v1").await.unwrap();
            assert_eq!(
                String::from_value(
                    object
                        .invoke(&caller.context(), "get", vec![])
                        .await
                        .unwrap()
                )
                .unwrap(),
                "approved"
            );
            let previous =
                app.provider("app.new_authority/v1").await.unwrap().unwrap();
            let conflict = graph
                .prepare(
                    3,
                    "trusted".into(),
                    Value::String("never-published".into()),
                )
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                graph.mount(3, conflict).await.unwrap(),
                Err(GraphFailure::ProviderConflict { .. })
            ));
            assert_eq!(
                app.provider("app.new_authority/v1").await.unwrap().unwrap(),
                previous
            );
            assert!(graph.discard(conflict).await.unwrap().unwrap());
            assert!(graph.discard(stale).await.unwrap().unwrap());
            caller.close().await.unwrap();
            assert_eq!(graph.retire(3, instance).await.unwrap().unwrap(), 4);
            assert!(
                app.provider("app.new_authority/v1")
                    .await
                    .unwrap()
                    .is_none()
            );
            drop(graph);
            drop(authority);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn staged_assembly_publishes_only_the_final_exact_export_set() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let source = r#"return function(ctx,input)
            return nil,function(_,second)
                return second:continue(function(_,last)
                    return ctx:object(ctx:describe('assembly.staged/v1'), {
                        get=function() return input end
                    })
                end)
            end
        end"#;
            let definition =
                definition("staged", source, vec![contract("staged")]);
            let prepared = app
                .prepare_assembly(
                    definition,
                    Value::String("third-stage".into()),
                )
                .await
                .unwrap();
            let parent = app.scope_root("staged-parent", vec![]).await.unwrap();
            let assembly = prepared.assembly(&app, app.interfaces()).unwrap();
            let installed = app
                .install_prepared_in(&parent.context(), assembly)
                .await
                .unwrap();
            let caller = app
                .scope_root("staged-caller", vec!["assembly.staged/v1".into()])
                .await
                .unwrap();
            let object = caller.require("assembly.staged/v1").await.unwrap();
            assert_eq!(
                String::from_value(
                    object
                        .invoke(&caller.context(), "get", vec![])
                        .await
                        .unwrap()
                )
                .unwrap(),
                "third-stage"
            );
            caller.close().await.unwrap();
            installed.retire().await.unwrap();
            parent.close().await.unwrap();
            drop(prepared);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn graph_capability_is_explicit_input_and_revokes_inside_a_live_lua_vm() {
    use composition_compat::ExportObject;
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let owner = app.scope_root("trust-owner", vec![]).await.unwrap();
            let authority = GraphAuthority::new(app.clone());
            let grant =
                authority.approve_graph_control(owner.context()).unwrap();
            let source = r#"return function(ctx,graph)
            return ctx:object(ctx:describe('assembly.capability/v1'), {
                get=function()
                    local result=graph:inspect()
                    if result.case=='ok' then return 'approved' end
                    return result.case..':'..result.value.case
                end
            })
        end"#;
            let mut definition = definition(
                "capability-input",
                source,
                vec![contract("capability")],
            );
            definition.input = Shape::Object(GraphControl::interface_id());
            let prepared = app
                .prepare_assembly(
                    definition,
                    Value::Object(grant.control.object),
                )
                .await
                .unwrap();
            let assembly = prepared.assembly(&app, app.interfaces()).unwrap();
            let installed = app
                .install_prepared_in(&owner.context(), assembly)
                .await
                .unwrap();
            let caller = app
                .scope_root(
                    "capability-caller",
                    vec!["assembly.capability/v1".into()],
                )
                .await
                .unwrap();
            let object =
                caller.require("assembly.capability/v1").await.unwrap();
            let first = object
                .invoke(&caller.context(), "get", vec![])
                .await
                .unwrap();
            assert_eq!(String::from_value(first).unwrap(), "approved");
            authority.revoke(grant.id).unwrap();
            let second = object
                .invoke(&caller.context(), "get", vec![])
                .await
                .unwrap();
            assert_eq!(String::from_value(second).unwrap(), "error:Revoked");
            caller.close().await.unwrap();
            installed.retire().await.unwrap();
            drop(prepared);
            drop(authority);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn failed_grandchild_reclaims_the_new_graph_without_becoming_a_successful_mount()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let mut root = definition(
                "failed-graph-root",
                "return function() end",
                vec![],
            );
            let mut bad = child("failed-grandchild", vec![]);
            bad.definition.factory.source =
                "return function() error('child-init-failed') end".into();
            root.children = vec![child("failed-graph-child", vec![bad])];
            let prepared = app
                .prepare_assembly(root, Value::String("input".into()))
                .await
                .unwrap();
            let parent =
                app.scope_root("failed-graph-parent", vec![]).await.unwrap();
            assert!(
                prepared
                    .install_in(&app, &parent.context(), app.interfaces())
                    .await
                    .is_err()
            );
            assert!(
                app.provider("assembly.failed-grandchild/v1")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(!app.status().await.unwrap().fibers.iter().any(|status| {
                [
                    "failed-graph-root",
                    "failed-graph-child",
                    "failed-grandchild",
                ]
                .contains(&status.name.as_str())
            }));
            parent.close().await.unwrap();
            drop(prepared);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
