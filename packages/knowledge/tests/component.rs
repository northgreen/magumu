mod common;
use common::*;
use composition_compat::{ComponentValue, ExportObject};
use composition_host::Application;
use magumu_knowledge::*;

#[tokio::test]
async fn generated_component_tools_use_structured_protocol_and_core_lifecycle()
{
    tokio::task::LocalSet::new()
        .run_until(component_roundtrip())
        .await;
}
async fn component_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let (store, authority) = store(&dir.path().join("db"));
    let app = Application::new();
    app.start().await.unwrap();
    let installed = app
        .install::<KnowledgeService>(KnowledgeServiceInputs {
            store,
            principal: "reader".into(),
            embedding: None,
            reranker: None,
        })
        .await
        .unwrap();
    let interface = KnowledgeService::interface_id().key();
    let scope = app
        .scope_root("knowledge-reader", vec![interface.clone()])
        .await
        .unwrap();
    let client = KnowledgeServiceClient::new(
        scope.require(&interface).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let command = MemoryCommand::Write(memory("SQLite真实结构化往返"));
    let wire = command.clone().into_value().unwrap();
    assert!(!matches!(wire, composition_compat::Value::String(_)));
    let entry = client.ctx_memory(command).await.unwrap().unwrap();
    assert_eq!(entry.revision, 1);
    let hits = client.ctx_search(query("结构化")).await.unwrap().unwrap();
    assert_eq!(hits.len(), 1);
    authority.0.set(false);
    assert_eq!(
        client
            .ctx_memory(MemoryCommand::Get(entry.id))
            .await
            .unwrap(),
        Err(Error::Denied)
    );
    installed.retire().await.unwrap();
    assert!(client.ctx_search(query("SQLite")).await.is_err());
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
