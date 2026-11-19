use super::*;
async fn setup() -> (Application, Client, Rc<Manager>) {
    let application = Application::new();
    super::test_language::install(&application).await;
    let tools = Tools::in_application(application.clone());
    let client = start_in_application(
        application.clone(),
        Config::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    client.snapshot().await.unwrap();
    let manager = Manager::install(application.clone(), tools).await.unwrap();
    (application, client, manager)
}
#[tokio::test]
async fn failed_reload_restores_previous_service_without_replaying_any_task() {
    tokio::task::LocalSet::new().run_until(async{
    let(application,client,manager)=setup().await;let directory=tempfile::tempdir().unwrap();let source=directory.path().join("model.lua");std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("components/model.lua"),&source).unwrap();let path=directory.path().join("model.json");std::fs::write(&path,serde_json::json!({"name":"model","backend":"lua","path":"model.lua","target":{"kind":"model","alias":"demo"}}).to_string()).unwrap();manager.load_file(&path).await.unwrap();let before=application.provider("agent.model_64656d6f/v1").await.unwrap().unwrap();std::fs::write(&source,"return function(ctx) error('intentional activation failure') end").unwrap();assert!(manager.reload("model").await.is_err());let after=application.provider("agent.model_64656d6f/v1").await.unwrap().unwrap();assert_ne!(before.fiber,after.fiber);let model=next_agent::components::model::client(application.clone(),"demo");let(sender,mut receiver)=tokio::sync::mpsc::channel(8);model.generate(ModelRequest { messages:vec![],tools:vec![], output_limit: Some(100) },sender,tokio_util::sync::CancellationToken::new()).await.unwrap();assert!(matches!(receiver.recv().await,Some(ModelEvent::Text(text))if text=="Lua组件模型已完成请求"));assert!(client.snapshot().await.unwrap().runs.is_empty());assert!(manager.list().await.unwrap().contains("model"));application.shutdown().await.unwrap();assert_eq!(application.executor().live_endpoints(),0);
}).await;
}
#[tokio::test]
async fn missing_grant_and_unknown_contract_failure_do_not_destroy_other_modules() {
    tokio::task::LocalSet::new().run_until(async{
    let(application,client,manager)=setup().await;let directory=tempfile::tempdir().unwrap();let source=directory.path().join("private.lua");std::fs::write(&source,"return function(ctx) ctx:require('agent.coordinator/v1') end").unwrap();let config=ComponentConfig::parse(&serde_json::json!({"name":"blocked","backend":"lua","path":"private.lua","target":{"kind":"service","interface":"test.blocked/v1"}}).to_string(),directory.path()).unwrap();assert!(manager.load(config,None).await.is_err());assert!(application.provider("agent.coordinator/v1").await.unwrap().is_some());assert!(client.snapshot().await.unwrap().runs.is_empty());assert!(!manager.list().await.unwrap().contains("blocked"));application.shutdown().await.unwrap();assert_eq!(application.executor().live_endpoints(),0);
}).await;
}
