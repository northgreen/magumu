//! 清理故障必须作为结构化Faulted返回，保留管理记录及core回执
use composition_compat::{
    Data, Shape, Value,
    assembly::{AssemblyDefinition, AssemblyFactory},
    language,
};
use composition_core::FiberState;
use composition_host::{
    Application,
    graph::{GraphAuthority, GraphControlClient, GraphFailure},
};
use std::collections::BTreeMap;
#[path = "../../test-support/language.rs"]
mod runtime;

#[tokio::test]
async fn graph_retirement_keeps_faulted_instance_and_explicit_failure_kind() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            runtime::install(&app).await;
            let owner = app.scope_root("fault-observer", vec![]).await.unwrap();
            let authority = GraphAuthority::new(app.clone());
            let grant =
                authority.approve_graph_control(owner.context()).unwrap();
            let graph =
                GraphControlClient::new(grant.control.object, owner.context())
                    .unwrap();
            let definition = AssemblyDefinition {
                name: "graph-fault".into(),
                factory: AssemblyFactory {
                    backend: "lua".into(),
                    version: 2,
                    source: "return function(ctx)
                    return function(cleanup) error('assembly cleanup fault') end
                end"
                    .into(),
                    backend_options: Data::Map(BTreeMap::new()),
                    limits: language::Limits::tool(),
                },
                input: Shape::Null,
                types: BTreeMap::new(),
                requires: vec![],
                provides: vec![],
                children: vec![],
            };
            graph.define(0, definition).await.unwrap().unwrap();
            let candidate = graph
                .prepare(1, "graph-fault".into(), Value::Null)
                .await
                .unwrap()
                .unwrap();
            let instance = graph.mount(1, candidate).await.unwrap().unwrap();
            assert!(matches!(
                graph.retire(2, instance).await.unwrap(),
                Err(GraphFailure::Faulted { .. })
            ));
            assert!(
                graph
                    .inspect()
                    .await
                    .unwrap()
                    .unwrap()
                    .instances
                    .contains(&instance)
            );
            let snapshot = app.status().await.unwrap();
            let faulted = snapshot
                .fibers
                .iter()
                .find(|status| status.name == "graph-fault")
                .unwrap();
            assert_eq!(faulted.state, FiberState::Faulted);
            assert!(faulted.pending_effects > 0);
            assert!(faulted.failed_effect.is_some());
            drop(graph);
            drop(authority);
            owner.close().await.unwrap();
            assert!(app.shutdown().await.is_err());
        })
        .await;
}
