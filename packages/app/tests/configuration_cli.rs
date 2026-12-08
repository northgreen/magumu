//! 配置工具必须在业务启动前退出，不创建历史、状态目录或远程Schema请求。
use magumu::configuration::Config;
use serde_json::{Value, json};
use std::{
    net::TcpListener,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(arguments)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("TEST_CONFIGURATION_SECRET", "MUST_NOT_APPEAR_IN_SCHEMA")
        .output()
        .unwrap()
}
fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
fn interaction_settings_use_the_real_file_schema() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    for value in [
        json!({"which_key":{}}),
        json!({"which_key":{"enabled":false,"delay_ms":0,"width":16,"height":5}}),
    ] {
        let text = value.to_string();
        magumu::configuration::parse_keymap(&text).unwrap();
        std::fs::write(root.join("keys.json"), text).unwrap();
        success(&run(
            root,
            &[
                "config",
                "check",
                "--component",
                "keymap",
                "--config",
                "keys.json",
            ],
        ));
    }
    for value in [
        json!({"which_key":{"width":15}}),
        json!({"which_key":{"delay_ms":60001}}),
    ] {
        assert!(
            magumu::configuration::parse_keymap(&value.to_string()).is_err()
        );
    }
}
#[test]
fn default_role_schema_and_check_use_existing_roles_before_startup() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let mut value = serde_json::to_value(Config::demo()).unwrap();
    value["default_role"] = json!("reviewer");
    let path = root.join("roles.json");
    std::fs::write(&path, value.to_string()).unwrap();
    success(&run(root, &["config", "check", "--config", "roles.json"]));
    let output = run(root, &["config", "schema", "--config", "roles.json"]);
    success(&output);
    let schema: Value = serde_json::from_slice(&output.stdout).unwrap();
    let field = &schema["definitions"]["agent"]["properties"]["default_role"];
    assert_eq!(field["enum"], json!([null, "implementer", "reviewer"]));
    assert_eq!(field["default"], Value::Null);
    assert!(field["description"].as_str().unwrap().contains("首次创建"));
    assert_eq!(field["examples"], json!(["implementer", "reviewer"]));
    for invalid in [json!("missing"), json!(""), json!(9)] {
        let constraint = if invalid.is_string() {
            "/enum"
        } else {
            "/type"
        };
        value["default_role"] = invalid;
        std::fs::write(&path, value.to_string()).unwrap();
        let output = run(root, &["config", "check", "--config", "roles.json"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("Configuration"), "{error}");
        assert!(error.contains("/default_role"), "{error}");
        assert!(error.contains(constraint), "{error}");
    }
    assert!(!root.join("state").exists());
    assert!(!root.join("home").exists());
}
#[test]
fn schema_and_docs_export_the_declared_documentation_without_starting_the_app()
{
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let output = run(root, &["config", "schema"]);
    success(&output);
    let schema: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(schema["$schema"], composition_config::DRAFT);
    assert!(
        schema["$id"]
            .as_str()
            .unwrap()
            .starts_with("urn:magumu:configuration:application:")
    );
    let repeated = run(root, &["config", "schema"]);
    success(&repeated);
    assert_eq!(
        output.stdout, repeated.stdout,
        "相同集合的导出必须逐字节稳定"
    );
    assert!(schema["properties"]["roles"].is_object());
    assert_eq!(
        schema["properties"]["permissions"]["$ref"],
        "#/definitions/agent/properties/permissions"
    );
    let permissions =
        &schema["definitions"]["agent"]["properties"]["permissions"];
    assert_eq!(permissions["default"], serde_json::json!([]));
    assert_eq!(permissions["maxItems"], 128);
    assert!(
        permissions["description"]
            .as_str()
            .unwrap()
            .contains("权限")
    );
    assert_eq!(permissions["examples"][0][0]["effect"], "deny");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("MUST_NOT_APPEAR")
    );
    assert!(
        !schema["properties"]
            .as_object()
            .unwrap()
            .contains_key("context_limit")
    );
    let document = run(root, &["config", "docs"]);
    success(&document);
    let document = String::from_utf8(document.stdout).unwrap();
    assert!(document.contains("/roles"));
    assert!(document.contains("/providers"));
    assert!(!root.join("state").exists());
    assert!(!root.join("home").exists());
}
#[test]
fn editor_association_does_not_fetch_remote_schema_or_create_a_session() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut value = serde_json::to_value(Config::demo()).unwrap();
    value["$schema"] =
        json!(format!("http://{}/schema", listener.local_addr().unwrap()));
    std::fs::write(
        root.join("valid.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    success(&run(root, &["config", "check", "--config", "valid.json"]));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!root.join("state").exists());
    assert!(!root.join("home").exists());
}
#[test]
fn standalone_keymap_and_startup_have_real_check_and_documentation_entries() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    for component in ["keymap", "startup"] {
        let output = run(root, &["config", "schema", "--component", component]);
        success(&output);
        let schema: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(schema["$schema"], composition_config::DRAFT);
        success(&run(root, &["config", "docs", "--component", component]));
    }
    std::fs::write(root.join("keys.json"), r#"{}"#).unwrap();
    success(&run(
        root,
        &[
            "config",
            "check",
            "--component",
            "keymap",
            "--config",
            "keys.json",
        ],
    ));
    std::fs::write(root.join("keys.json"), r#"{"version":2}"#).unwrap();
    assert!(
        !run(
            root,
            &[
                "config",
                "check",
                "--component",
                "keymap",
                "--config",
                "keys.json"
            ]
        )
        .status
        .success()
    );
    std::fs::write(root.join("startup.json"), r#"{"log_level":"info"}"#)
        .unwrap();
    success(&run(
        root,
        &[
            "config",
            "check",
            "--component",
            "startup",
            "--config",
            "startup.json",
        ],
    ));
    std::fs::write(
        root.join("startup.json"),
        r#"{"memory":true,"journal":"history"}"#,
    )
    .unwrap();
    assert!(
        !run(
            root,
            &[
                "config",
                "check",
                "--component",
                "startup",
                "--config",
                "startup.json"
            ]
        )
        .status
        .success()
    );
    assert!(!root.join("state").exists());
}
#[test]
fn check_rejects_unknown_fields_and_invalid_schema_metadata() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    for extra in [json!({"unexpected":true}), json!({"$schema":42})] {
        let mut value = serde_json::to_value(Config::demo()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        std::fs::write(
            root.join("invalid.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        assert!(
            !run(root, &["config", "check", "--config", "invalid.json"])
                .status
                .success()
        );
    }
    assert!(!root.join("state").exists());
}

#[test]
fn responses_uses_its_own_offline_parameters_and_keeps_adapters_open() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["providers"] = json!([{
        "name": "local",
        "adapter": "openai-responses",
        "endpoint": "http://127.0.0.1:9/responses",
        "models": [{
            "name": "fixture",
            "model": "fixture",
            "context_length": 8192,
            "parameters": {"reasoning": {"effort": "low"}}
        }]
    }]);
    let file = root.join("responses.json");
    let check = |document: &Value| {
        std::fs::write(&file, serde_json::to_vec(document).unwrap()).unwrap();
        run(root, &["config", "check", "--config", "responses.json"])
    };
    success(&check(&document));
    document["providers"][0]["models"][0]["parameters"]["seed"] = json!(42);
    assert!(!check(&document).status.success());
    document["providers"][0]["adapter"] = json!("third-party-fixture");
    success(&check(&document));
    assert!(!root.join("state").exists());
}

#[test]
fn removed_user_version_fields_have_actionable_source_errors() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let base = serde_json::to_value(Config::demo()).unwrap();
    for (field, document) in [
        ("version", {
            let mut document = base.clone();
            document["version"] = json!(2);
            document
        }),
        ("adapter_version", {
            let mut document = base.clone();
            document["providers"] = json!([{
                "name": "fixture",
                "adapter": "openai-responses",
                "adapter_version": 3,
                "endpoint": "http://127.0.0.1:9/responses",
                "models": []
            }]);
            document
        }),
    ] {
        std::fs::write(root.join("old.json"), document.to_string()).unwrap();
        let output = run(root, &["config", "check", "--config", "old.json"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("请删除") && error.contains(field), "{error}");
    }
}
