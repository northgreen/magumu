//! 同一交付样例与最终二进制Schema经正式来源加载后执行Responses综合回环。
#[path = "../../run-controller/tests/responses_images.rs"]
mod roundtrip;
use magumu::sources::{ConfigSelection, UserDirectories, load_config};
use magumu_run_controller::{AgentSettings, ProviderConfig};
use std::{fs, path::Path, process::Command};

#[tokio::test(flavor = "current_thread")]
async fn distribution_sources_schema_tools_images_reasoning_and_restore() {
    tokio::task::LocalSet::new()
        .run_until(roundtrip::scenario_with_config(load_distribution))
        .await;
}

fn load_distribution(root: &Path, provider: ProviderConfig) -> AgentSettings {
    let dist = root.join("dist");
    fs::create_dir_all(dist.join("schema")).unwrap();
    let schema_path = dist.join("schema/application.schema.json");
    let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["config", "schema", "--out"])
        .arg(&schema_path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let schema: serde_json::Value =
        serde_json::from_slice(&fs::read(&schema_path).unwrap()).unwrap();
    assert!(schema["$id"].as_str().unwrap().starts_with("urn:magumu:"));
    let mut config: serde_json::Value =
        serde_json::from_str(include_str!("../config.example.json")).unwrap();
    assert_eq!(config["$schema"], "schema/application.schema.json");
    config["providers"] = serde_json::json!([provider]);
    assert!(config.get("version").is_none());
    assert!(config["providers"][0].get("adapter_version").is_none());
    let config_path = dist.join("config.example.json");
    fs::write(&config_path, config.to_string()).unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["config", "check", "--config"])
        .arg(&config_path)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let loaded = load_config(&ConfigSelection {
        explicit: Some(config_path.canonicalize().unwrap()),
        environment: None,
        directories: UserDirectories {
            config: root.join("global"),
            state: root.join("state"),
            cache: root.join("cache"),
        },
        project: root.into(),
        project_trusted: false,
    })
    .unwrap();
    let definition =
        magumu::configuration::discovery::catalog(&loaded.document)
            .unwrap()
            .compile()
            .unwrap();
    definition.validate(&loaded.document).unwrap();
    assert!(
        loaded
            .sources
            .iter()
            .any(|source| source.status == "loaded")
    );
    loaded.config.agent
}
