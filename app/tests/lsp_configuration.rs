//! LSP 配置须经过真实应用目录与Reader，检查路径保持零服务器进程。
use magumu::configuration;
use magumu::configuration::Config;
use magumu_run_controller::Application;
use serde_json::{Value, json};

fn document(root: &std::path::Path) -> Value {
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["lsp"] = json!({
        "servers": [{
            "name": "runtime",
            "workspace": root,
            "language": "rust",
            "program": root.join("must-not-execute"),
            "args": [],
            "timeout_ms": 10000,
        }],
    });
    document
}

#[test]
fn lsp_application_schema_check_is_offline_and_strict() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let mut value = document(directory.path());
    let schema = configuration::builtin_definition().unwrap();
    schema.validate(&value).unwrap();
    std::fs::write(&path, value.to_string()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["config", "check", "--config"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    value["lsp"]["unrecognized"] = json!(true);
    assert!(schema.validate(&value).is_err());
    assert!(!directory.path().join("must-not-execute").exists());
}

#[tokio::test]
async fn lsp_bootstrap_reads_the_owned_configuration_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let installed =
                configuration::install(&app, &document(directory.path()))
                    .await
                    .unwrap();
            let config = installed.bootstrap(Config::demo()).await.unwrap();
            assert_eq!(config.lsp.servers.len(), 1);
            assert_eq!(config.lsp.servers[0].name, "runtime");
            drop(installed);
            app.shutdown().await.unwrap();
        })
        .await;
}
