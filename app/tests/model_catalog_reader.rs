//! 配置服务Reader冻结目录物化值；后续目录文件变化不改变已有发布。
use next_agent::{Application, Config, model_catalog::*};
use next_agents::configuration;
use serde_json::json;
#[tokio::test(flavor = "current_thread")]
async fn published_reader_survives_catalog_removal_and_keeps_capabilities() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("catalog.json");
            let catalog = ModelCatalog::new(
                vec![Entry {
                    provider: "origin".into(),
                    model: "org/model".into(),
                    name: None,
                    source: "fixture-source".into(),
                    field_sources: Default::default(),
                    metadata: Metadata {
                        context_length: Some(32768),
                        max_output_tokens: Some(2048),
                        reasoning: Some(true),
                        input_modalities: Some(vec!["text".into(), "image".into()]),
                        ..Default::default()
                    },
                }],
                "fixture".into(),
            )
            .unwrap();
            next_agents::model_catalog::save(&catalog, &path).unwrap();
            let document = json!({
                "version": 2,
                "roles": [{"name": "fixture", "system_prompt": "fixture", "tools": []}],
                "catalogs": [{"name": "pi", "path": path}],
                "providers": [{
                    "name": "proxy",
                    "adapter": "openai-chat-completions",
                    "endpoint": "http://127.0.0.1:9/generate",
                    "models": [{"model": "org/remote", "metadata_from": "origin/org/model"}]
                }]
            });
            let original = Config::parse(&document.to_string()).unwrap();
            configuration::discovery::catalog(&document)
                .unwrap()
                .compile()
                .unwrap()
                .validate(&document)
                .unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let installed = configuration::install(&app, &document).await.unwrap();
            std::fs::remove_file(path).unwrap();
            for _ in 0..2 {
                let config = installed.bootstrap(original.clone()).await.unwrap();
                assert_eq!(config.providers[0].models[0].context_length, 32768);
                assert_eq!(config.providers[0].models[0].output_limit(), Some(2048));
                assert_eq!(
                    config.providers[0].models[0].input_modalities,
                    Some(vec!["text".into(), "image".into()]),
                );
                let metadata = &config.model_metadata["proxy/org/remote"];
                assert_eq!(metadata.metadata.reasoning, Some(true));
                assert_eq!(metadata.metadata.tools, None);
                assert_eq!(metadata.sources["context_length"], "fixture-source");
                config.validate().unwrap();
            }
            app.shutdown().await.unwrap();
        })
        .await;
}
