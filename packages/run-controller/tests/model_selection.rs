//! 真实Application/core目录验证默认值、恢复和动态卸载后的选择。
use magumu_run_controller::*;
use std::{collections::BTreeMap, rc::Rc};
#[tokio::test(flavor = "current_thread")]
async fn provider_registration_accepts_its_already_published_directory_entry() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, directory) = engine(None).await;
            components::adapter::install_builtin(&application)
                .await
                .unwrap();
            let provider: ProviderConfig =
                serde_json::from_value(serde_json::json!({
                "name": "late",
                "adapter": "openai-chat-completions",
                    "endpoint": "http://127.0.0.1:9/unused",
                    "models": [{"model": "remote", "context_length": 32768}]
                }))
                .unwrap();
            components::providers::install(
                &application,
                std::slice::from_ref(&provider),
            )
            .await
            .unwrap();
            // Actor可先收到目录快照，再收到Provider管理命令。
            client.snapshot().await.unwrap();
            client
                .command(Command::RegisterProvider(Box::new(
                    provider.clone().into(),
                )))
                .await
                .unwrap();
            let id = add(&client, "late/remote", directory.path()).await;
            let snapshot = client.snapshot().await.unwrap();
            assert_eq!(snapshot.agents[&id].model, "late/remote");
            assert!(snapshot.runs.is_empty());
            assert!(
                client
                    .command(Command::RegisterProvider(Box::new(
                        provider.into()
                    )))
                    .await
                    .is_err()
            );
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
async fn engine(
    default: Option<&str>,
) -> (Application, Client, tempfile::TempDir) {
    let application = Application::new();
    application.start().await.unwrap();
    for alias in ["zeta/org/first", "alpha/second"] {
        components::model_directory::declare(&application, alias)
            .await
            .unwrap();
    }
    let mut config = AgentSettings::demo();
    config.default_model = default.map(str::to_owned);
    let models = BTreeMap::from([
        (
            "zeta/org/first".into(),
            Rc::new(ScriptedModel(Default::default())) as Rc<dyn Model>,
        ),
        (
            "alpha/second".into(),
            Rc::new(ScriptedModel(Default::default())) as Rc<dyn Model>,
        ),
    ]);
    let client = start_in_application(
        application.clone(),
        config,
        models,
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    client.snapshot().await.unwrap();
    (application, client, tempfile::tempdir().unwrap())
}
async fn add(client: &Client, model: &str, path: &std::path::Path) -> Id {
    client
        .command(Command::CreateAgent {
            name: "fixture".into(),
            role: "reviewer".into(),
            model: model.into(),
            workspace: path.into(),
        })
        .await
        .unwrap()
}
#[tokio::test(flavor = "current_thread")]
async fn runtime_default_only_affects_future_choices_and_missing_switches() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, directory) =
                engine(Some("alpha/second")).await;
            let first = add(&client, "", directory.path()).await;
            assert_eq!(
                client.snapshot().await.unwrap().agents[&first].model,
                "alpha/second"
            );
            client
                .command(Command::SetDefaultModel("zeta/org/first".into()))
                .await
                .unwrap();
            let second = add(&client, "", directory.path()).await;
            let snapshot = client.snapshot().await.unwrap();
            assert_eq!(snapshot.agents[&first].model, "alpha/second");
            assert_eq!(snapshot.agents[&second].model, "zeta/org/first");
            assert_eq!(snapshot.default_model_source, "runtime");
            client
                .command(Command::ChangeModel {
                    agent: first,
                    model: "missing/org/model".into(),
                })
                .await
                .unwrap();
            let snapshot = client.snapshot().await.unwrap();
            assert_eq!(snapshot.agents[&first].model, "zeta/org/first");
            assert_eq!(snapshot.model_selections[&first].reason, "default");
            assert!(snapshot.runs.is_empty());
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn declaration_order_and_unloaded_default_resolve_through_core() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (application, client, directory) =
                engine(Some("missing/default")).await;
            let first = add(&client, "missing/model", directory.path()).await;
            assert_eq!(
                client.snapshot().await.unwrap().agents[&first].model,
                "zeta/org/first"
            );
            let owner = application
                .provider(&components::model::interface("zeta/org/first"))
                .await
                .unwrap()
                .unwrap();
            application.retire(owner.fiber).await.unwrap();
            client
                .command(Command::ChangeModel {
                    agent: first,
                    model: "zeta/org/first".into(),
                })
                .await
                .unwrap();
            let snapshot = client.snapshot().await.unwrap();
            assert_eq!(snapshot.agents[&first].model, "alpha/second");
            assert!(snapshot.runs.is_empty());
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
