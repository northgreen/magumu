//! 真实Application/core目录验证默认值、恢复和动态卸载后的选择。
use next_agent::*;
use std::{collections::BTreeMap, rc::Rc};
async fn engine(default: Option<&str>) -> (Application, Client, tempfile::TempDir) {
    let application = Application::new();
    application.start().await.unwrap();
    for alias in ["zeta/org/first", "alpha/second"] {
        components::model_directory::declare(&application, alias)
            .await
            .unwrap();
    }
    let mut config = Config::demo();
    config.agent.default_model = default.map(str::to_owned);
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
    .unwrap();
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
            let (application, client, directory) = engine(Some("alpha/second")).await;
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
            assert_eq!(snapshot.model_selections[&first]["reason"], "default");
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
            let (application, client, directory) = engine(Some("missing/default")).await;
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
