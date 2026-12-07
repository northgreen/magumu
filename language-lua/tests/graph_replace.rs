//! 固定宿主启动后编译Backend；以真实Lua状态检验失败保旧和批次替换
use composition_compat::{
    Contract, InterfaceId, Method, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory},
};
use composition_host::{
    Application,
    graph::{GraphAuthority, GraphControlClient},
};
use std::collections::BTreeMap;
#[path = "../../test-support/language.rs"]
mod runtime;

fn definition(source: &str) -> AssemblyDefinition {
    AssemblyDefinition {
        name: "replace".into(),
        factory: AssemblyFactory {
            backend: "lua".into(),
            version: 2,
            source: source.into(),
            backend_options: composition_compat::Data::Map(BTreeMap::new()),
            limits: composition_compat::language::Limits::tool(),
        },
        input: Shape::String,
        types: BTreeMap::new(),
        requires: vec![],
        provides: vec![Contract {
            interface: InterfaceId {
                namespace: "app".into(),
                name: "replace_test".into(),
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
        }],
        children: vec![],
    }
}
const SOURCE: &str = r#"return function(ctx,input)
    local count = 0
    return ctx:object(ctx:describe('app.replace_test/v1'), {
        get = function() count=count+1; return input..':'..count end
    })
end"#;

#[tokio::test]
async fn graph_replace_keeps_old_vm_state_on_failure_and_publishes_new_instance_once()
 {
    tokio::task::LocalSet::new()
        .run_until(check_replace())
        .await;
}
async fn check_replace() {
    let app = Application::new();
    runtime::install(&app).await;
    let authority = GraphAuthority::new(app.clone());
    let scope = app.scope_root("graph-owner", vec![]).await.unwrap();
    let grant = authority.approve_graph_control(scope.context()).unwrap();
    let graph =
        GraphControlClient::new(grant.control.object, scope.context()).unwrap();
    let revision = graph.define(0, definition(SOURCE)).await.unwrap().unwrap();
    let candidate = graph
        .prepare(revision, "replace".into(), Value::String("old".into()))
        .await
        .unwrap()
        .unwrap();
    graph.mount(revision, candidate).await.unwrap().unwrap();
    let old_binding =
        app.provider("app.replace_test/v1").await.unwrap().unwrap();
    let caller = app
        .scope_root("reader", vec!["app.replace_test/v1".into()])
        .await
        .unwrap();
    let old = caller.require("app.replace_test/v1").await.unwrap();
    assert!(
        matches!(old.invoke(&caller.context(), "get", vec![]).await.unwrap(), Value::String(value) if value == "old:1")
    );

    // 激活失败只回收隔离候选，旧VM和同一计数器继续运行
    let revision = graph.inspect().await.unwrap().unwrap().revision;
    let revision = graph
        .define(
            revision,
            definition(
                "return function(ctx,input) error('candidate failure') end",
            ),
        )
        .await
        .unwrap()
        .unwrap();
    let failed = graph
        .prepare(revision, "replace".into(), Value::String("bad".into()))
        .await
        .unwrap()
        .unwrap();
    assert!(graph.replace(revision, failed).await.unwrap().is_err());
    assert_eq!(
        app.provider("app.replace_test/v1").await.unwrap().unwrap(),
        old_binding
    );
    assert!(
        matches!(old.invoke(&caller.context(), "get", vec![]).await.unwrap(), Value::String(value) if value == "old:2")
    );
    graph.discard(failed).await.unwrap().unwrap();
    caller.close().await.unwrap();

    let revision = graph
        .define(revision, definition(SOURCE))
        .await
        .unwrap()
        .unwrap();
    let candidate = graph
        .prepare(revision, "replace".into(), Value::String("new".into()))
        .await
        .unwrap()
        .unwrap();
    graph.replace(revision, candidate).await.unwrap().unwrap();
    let new_binding =
        app.provider("app.replace_test/v1").await.unwrap().unwrap();
    assert_ne!(old_binding, new_binding);
    let caller = app
        .scope_root("new-reader", vec!["app.replace_test/v1".into()])
        .await
        .unwrap();
    let new = caller.require("app.replace_test/v1").await.unwrap();
    assert!(
        matches!(new.invoke(&caller.context(), "get", vec![]).await.unwrap(), Value::String(value) if value == "new:1")
    );
    assert!(old.invoke(&caller.context(), "get", vec![]).await.is_err());
    caller.close().await.unwrap();
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
