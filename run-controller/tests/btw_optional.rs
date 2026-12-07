//! 显式关闭btw时，真实协调器拒绝创建支线并保持零模型请求。
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{collections::BTreeMap, rc::Rc};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn disabled_btw_does_not_start_a_domain(
        name in "[a-z]{2,16}", prompt in "[a-z中]{1,60}",
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all()
            .build().unwrap().block_on(async {
                tokio::task::LocalSet::new().run_until(async {
                    let directory = tempfile::tempdir().unwrap();
                    let mut config = AgentSettings::demo();
                    config.btw.enabled = false;
                    let role = config.roles[0].name.clone();
                    let value = serde_json::to_value(&config).unwrap();
                    assert_eq!(value["btw"]["enabled"], false);
                    let config: AgentSettings = serde_json::from_value(value).unwrap();
                    let client = start(
                        config,
                        BTreeMap::from([("demo".into(),
                            Rc::new(DemoModel) as Rc<dyn Model>)]),
                        Tools::default(), Journal::memory(), Snapshot::default(),
                    ).unwrap().client;
                    let agent = client.command(Command::CreateAgent {
                        name, role, model: "demo".into(),
                        workspace: directory.path().into(),
                    }).await.unwrap();
                    assert!(matches!(client.command(Command::StartBtw {
                        agent, text: prompt,
                    }).await, Err(Error::ToolUnavailable(feature))
                        if feature == "btw"));
                    let state = client.snapshot().await.unwrap();
                    assert!(state.subagents.is_empty());
                    assert!(state.runs.is_empty());
                    client.shutdown().await.unwrap();
                }).await;
            });
    }
}
