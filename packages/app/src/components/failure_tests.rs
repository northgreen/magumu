//! 组件加载失败的隔离与恢复；直接检查服务可用性、任务记录和最终端点回收
use super::*;

async fn setup() -> (Application, Client, Rc<Manager>) {
    let application = Application::new();
    super::test_language::install(&application).await;
    let tools = Tools::in_application(application.clone());
    let client = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    client.snapshot().await.unwrap();
    let manager = Manager::install(application.clone(), tools).await.unwrap();
    (application, client, manager)
}

#[tokio::test]
async fn failed_reload_keeps_previous_identity_epoch_and_service_without_replaying_any_task()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("model.lua");
            let manifest = directory.path().join("model.json");

            // 先加载可调用的实现，记录原服务身份，随后只破坏候选源码
            let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("components/model.lua");
            std::fs::copy(example, &source).unwrap();
            let config = serde_json::json!({
                "name": "model",
                "backend": "lua",
                "backend_version": 2,
                "path": "model.lua",
                "target": {"kind": "model", "alias": "demo"}
            });
            std::fs::write(&manifest, config.to_string()).unwrap();
            manager.load_file(&manifest).await.unwrap();
            let previous = application
                .provider("agent.model_64656d6f/v6")
                .await
                .unwrap()
                .unwrap();

            std::fs::write(
                &source,
                "return function(ctx) error('intentional activation failure') end",
            )
            .unwrap();
            assert!(manager.reload("model").await.is_err());

            // 候选失败不触碰旧工厂，身份、代次及仍可调用的实现完全保留
            let restored = application
                .provider("agent.model_64656d6f/v6")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(previous, restored);
            let model = magumu_run_controller::components::model::client(application.clone(), "demo");
            let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
            let request = ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![],
                tools: vec![],
                output_limit: Some(100),
            };
            model
                .generate(request, sender, tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            assert!(matches!(
                receiver.recv().await,
                Some(ModelEvent::Text(text)) if text == "Lua组件模型已完成请求"
            ));

            assert!(client.snapshot().await.unwrap().runs.is_empty());
            let inventory = manager.list().await.unwrap();
            let module = inventory
                .modules
                .iter()
                .find(|module| module.name == "model")
                .unwrap();
            assert_eq!(module.id, format!("{:?}", restored.fiber));
            assert_eq!(module.epoch, Some(restored.epoch));
            assert_eq!(module.state, inventory::ModuleState::Active);
            assert_eq!(module.interface, "agent.model_64656d6f/v6");
            assert_eq!(module.native_instances, 0);
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn missing_grant_and_unknown_contract_failure_do_not_destroy_other_modules()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, manager) = setup().await;
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("private.lua");

            // 未声明requires，脚本不能借加载器的权限读取协调器
            std::fs::write(
                &source,
                "return function(ctx) ctx:require('agent.coordinator/v5') end",
            )
            .unwrap();
            let manifest = serde_json::json!({
                "name": "blocked",
                "backend": "lua",
                "backend_version": 2,
                "path": "private.lua",
                "target": {"kind": "service", "interface": "test.blocked/v1"}
            });
            let config =
                ComponentConfig::parse(&manifest.to_string(), directory.path())
                    .unwrap();
            assert!(manager.load(config, None).await.is_err());

            // 拒绝候选不能破坏已有服务，也不能留下成功注册或新任务
            assert!(
                application
                    .provider("agent.coordinator/v5")
                    .await
                    .unwrap()
                    .is_some()
            );
            assert!(client.snapshot().await.unwrap().runs.is_empty());
            let inventory = manager.list().await.unwrap();
            assert!(
                !inventory
                    .modules
                    .iter()
                    .any(|module| module.name == "blocked")
            );

            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
