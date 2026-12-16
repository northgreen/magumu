//! 独立进程验证CLI、严格配置与headless边界，输入均位于临时目录
use std::process::Command;
#[path = "fixtures/scripted_model.rs"]
mod scripted_model;
#[allow(dead_code)]
#[path = "../../test-support/language.rs"]
mod test_language;
#[test]
fn configured_prompt_files_and_keys_execute_the_offline_headless_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    let model = scripted_model::ScriptedModel::start(dir.path());
    std::fs::write(dir.path().join("proof.txt"), "observable").unwrap();
    std::fs::write(dir.path().join("prompt.md"), "只读检查工作区").unwrap();
    let mut config = serde_json::json!({
        "roles": [
            {
                "name": "reader",
                "system_prompt_file": "prompt.md",
                "tools": ["fs.list"]
            }
        ],
        "providers": []
    });
    let fixture: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&model.config).unwrap())
            .unwrap();
    config["providers"] = fixture["providers"].clone();
    std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
    std::fs::write(
        dir.path().join("keys.json"),
        r#"{"global":[{"keys":["Ctrl+j"],"action":"edit.newline"},
            {"keys":["F10"],"action":"ui.quit"}]}"#,
    )
    .unwrap();
    let output = model
        .command()
        .arg("--memory")
        .arg("--headless")
        .args(["--log-level", "debug", "--log-dir"])
        .arg(dir.path().join("logs"))
        .arg("--config")
        .arg(dir.path().join("config.json"))
        .arg("--keys")
        .arg(dir.path().join("keys.json"))
        .arg("--workspace")
        .arg(dir.path())
        .arg("--prompt")
        .arg("inspect files")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let turn: magumu_run_controller::ConversationTurn =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        turn.execution.state,
        magumu_run_controller::TaskState::Completed
    );
    assert!(
        turn.execution
            .result
            .as_deref()
            .unwrap()
            .contains("proof.txt")
    );
    assert!(!output.stdout.contains(&27));
    let diagnostics = dir.path().join("logs/diagnostic.jsonl");
    assert_headless_assembly(&diagnostics);
}

fn assert_headless_assembly(path: &std::path::Path) {
    let log = std::fs::read_to_string(path).unwrap();
    let records = log
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let entry = |name| {
        records
            .iter()
            .map(|record| &record["fields"])
            .find(|fields| {
                fields["event"] == "app_entry_assembly"
                    && fields["frontend"] == name
            })
            .unwrap()
    };
    let shared = entry("shared");
    let headless = entry("headless");
    assert!(
        shared["application_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    let retired = entry("headless-retired");
    assert_eq!(shared["application_id"], headless["application_id"]);
    assert_eq!(shared["application_id"], retired["application_id"]);
    assert!(records.iter().any(|record| {
        let fields = &record["fields"];
        fields["event"] == "app_product_entry_retired"
            && fields["profile"] == "headless"
            && fields["application_id"] == shared["application_id"]
    }));
    assert_eq!(
        shared["components"].as_u64().unwrap() + 1,
        headless["components"].as_u64().unwrap()
    );
    let components = |frontend| {
        records
            .iter()
            .map(|record| &record["fields"])
            .filter(move |fields| {
                fields["event"] == "app_entry_component"
                    && fields["frontend"] == frontend
            })
    };
    let active = components("headless")
        .find(|fields| fields["name"] == "assembly:app.headless/v1")
        .unwrap();
    assert_eq!(active["state"], "Active");
    assert!(
        active["dependencies"]
            .as_str()
            .is_some_and(|deps| deps != "[]")
    );
    assert!(components("headless-retired").all(|fields| {
        fields["component"] != active["component"]
            && fields["name"] != active["name"]
    }));
}

#[test]
fn invalid_cli_and_nonterminal_tui_fail_cleanly() {
    let directory = tempfile::tempdir().unwrap();
    for args in [
        vec!["--unknown"],
        vec!["--memory", "--journal", "unused.jsonl"],
        vec!["--memory"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
            .args(args)
            .env("HOME", directory.path())
            .env("XDG_CONFIG_HOME", directory.path().join("config"))
            .env("XDG_STATE_HOME", directory.path().join("state"))
            .env_remove("MAGUMU_CONFIG")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!output.stdout.contains(&27));
        assert!(!std::path::Path::new("unused.jsonl").exists());
    }
}
#[test]
fn strict_configured_lua_model_runs_headless_without_loading_ui_or_touching_the_terminal()
 {
    let directory = tempfile::tempdir().unwrap();
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("components/model.lua"),
        directory.path().join("model.lua"),
    )
    .unwrap();
    let config = serde_json::json!({
        "roles": [{"name": "reader", "system_prompt": "只读测试", "tools": []}],
        "providers": [],
        "components": [
            {
                "name": "model",
                "backend": "lua",
                "backend_version": 2,
                "path": "model.lua",
                "target": {"kind": "model", "alias": "demo"}
            },
            {
                "name": "lua-runtime",
                "backend": "native",
                "path": test_language::library_path(),
                "target": {"kind": "backend", "language": "lua", "version": 2}
            },
            {
                "name": "headless-skip",
                "backend": "lua",
                "backend_version": 2,
                "path": "not-installed-ui.lua",
                "target": {
                    "kind": "service",
                    "interface": "late.skipped/v1",
                    "ui": true
                }
            }
        ]
    });
    let path = directory.path().join("config.json");
    std::fs::write(&path, config.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["--memory", "--headless", "--no-log", "--config"])
        .arg(&path)
        .arg("--workspace")
        .arg(directory.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let turn: magumu_run_controller::ConversationTurn =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        turn.execution.state,
        magumu_run_controller::TaskState::Completed
    );
    assert_eq!(
        turn.execution.result.as_deref(),
        Some("Lua组件模型已完成请求")
    );
    assert!(!output.stdout.contains(&27));
}
