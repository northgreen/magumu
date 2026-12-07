//! 独立组件发布物的离线发现、候选身份与本地引用导出。
use magumu::configuration::Config;
use magumu::configuration::{Catalog, discovery};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn schema() -> Value {
    json!({
        "$schema": composition_config::DRAFT,
        "$id": "urn:example:unknown-component",
        "description": "未知组件自己的问候配置；修改随组件重载生效。",
        "type": "object",
        "additionalProperties": false,
        "required": ["greeting"],
        "properties": {
            "greeting": {
                "description": "组件返回的问候文字。",
                "$ref": "#/definitions/Shared"
            }
        },
        "definitions": {
            "Shared": {
                "description": "本组件的同名定义。",
                "type": "string",
                "minLength": 1
            }
        }
    })
}
fn fixture(root: &Path) -> Value {
    let code = root.join("unknown.lua");
    std::fs::write(&code, "error('discovery must not execute me')").unwrap();
    let publication = json!({
        "version": 1,
        "backend": "lua",
        "interface": "app.unknown/v1",
        "source_sha256": format!("{:x}", Sha256::digest(
            std::fs::read(&code).unwrap())),
        "schema": schema()
    });
    std::fs::write(discovery::publication_path(&code), publication.to_string())
        .unwrap();
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["components"] = json!([{
        "name": "unknown",
        "backend": "lua",
        "backend_version": 2,
        "path": code,
        "target": {
            "kind": "service",
            "interface": "app.unknown/v1"
        },
        "settings": {"greeting": "PRIVATE_INSTANCE_VALUE"}
    }]);
    document
}

#[test]
fn adapter_published_schemas_extend_offline_provider_validation_and_documentation()
 {
    let major =
        magumu_run_controller::components::adapter::ADAPTER_PROTOCOL_MAJOR;
    let directory = tempfile::tempdir().unwrap();
    let code = directory.path().join("adapter.module");
    let bytes = b"not executable; offline discovery must never load this file";
    std::fs::write(&code, bytes).unwrap();
    let options = json!({
        "description":"连接选项", "type":"object", "additionalProperties":false,
        "properties":{"region":{"description":"目标区域", "type":"string"}},
        "required":["region"]
    });
    let parameters = json!({
        "description":"模型参数", "type":"object", "additionalProperties":false,
        "properties":{"style":{"description":"回答风格", "type":"string"}}
    });
    std::fs::write(discovery::publication_path(&code), json!({
        "version":1, "backend":"native",
        "interface":magumu_run_controller::components::adapter::interface("future", major),
        "source_sha256":format!("{:x}", Sha256::digest(bytes)),
        "schema":{"description":"此Adapter不接受实例设置。", "type":"object", "additionalProperties":false},
        "adapter_options_schema":options, "model_parameters_schema":parameters,
    }).to_string()).unwrap();
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["components"] = json!([{
        "name":"future", "backend":"native", "path":code,
        "target":{"kind":"adapter", "api_type":"future", "version":major}
    }]);
    document["providers"] = json!([{
        "name":"local", "adapter":"future", "endpoint":"http://127.0.0.1:1/v1",
        "options":{"region":"test"},
        "models":[{"name":"one", "model":"test", "context_length":32768,
            "max_output_tokens":4096, "parameters":{"style":"concise"}}]
    }]);
    let catalog = discovery::catalog(&document).unwrap();
    let compiled = catalog.compile().unwrap();
    compiled.validate(&document).unwrap();
    assert!(compiled.schema().to_string().contains("回答风格"));
    assert_local_references(compiled.schema(), compiled.schema());
    document["providers"][0]["models"][0]["parameters"]["style"] = json!(42);
    assert!(compiled.validate(&document).is_err());
    document["providers"][0]["options"] = json!({});
    assert!(compiled.validate(&document).is_err());
}
fn assert_local_references(root: &Value, node: &Value) {
    if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
        assert!(reference.starts_with('#'));
        assert!(root.pointer(&reference[1..]).is_some(), "{reference}");
    }
    match node {
        Value::Object(object) => {
            for child in object.values() {
                assert_local_references(root, child);
            }
        }
        Value::Array(array) => {
            for child in array {
                assert_local_references(root, child);
            }
        }
        _ => {}
    }
}
#[test]
fn unknown_component_settings_are_validated_without_changing_central_config() {
    let temporary = tempfile::tempdir().unwrap();
    let document = fixture(temporary.path());
    assert!(serde_json::from_value::<Config>(document.clone()).is_err());
    let catalog = discovery::catalog(&document).unwrap();
    let compiled = catalog.compile().unwrap();
    compiled.validate(&document).unwrap();
    assert_local_references(compiled.schema(), compiled.schema());
    assert!(
        !compiled
            .schema()
            .to_string()
            .contains("PRIVATE_INSTANCE_VALUE")
    );
    assert!(catalog.definition("component.unknown").is_some());
    assert!(
        Config::parse(&discovery::startup_document(&document).to_string())
            .is_ok()
    );

    let mut invalid = document.clone();
    invalid["components"][0]["settings"]["greeting"] = json!(42);
    assert!(discovery::catalog(&invalid).is_err());
    invalid["components"][0]["settings"] = json!({"greeting":"ok", "extra":1});
    assert!(discovery::catalog(&invalid).is_err());
}
#[test]
fn publication_must_match_code_identity_and_have_complete_documentation() {
    let temporary = tempfile::tempdir().unwrap();
    let document = fixture(temporary.path());
    let code = temporary.path().join("unknown.lua");
    let publication = discovery::publication_path(&code);
    let original = std::fs::read_to_string(&publication).unwrap();
    let mut broken: Value = serde_json::from_str(&original).unwrap();
    broken["schema"]["properties"]["greeting"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    broken["schema"]["definitions"]["Shared"]
        .as_object_mut()
        .unwrap()
        .remove("description");
    std::fs::write(&publication, broken.to_string()).unwrap();
    assert!(discovery::catalog(&document).is_err());
    broken["schema"] = schema();
    broken["schema"]["properties"]["greeting"]["type"] = json!("bogus");
    std::fs::write(&publication, broken.to_string()).unwrap();
    assert!(discovery::catalog(&document).is_err());
    std::fs::write(&publication, original).unwrap();
    std::fs::write(&code, "different candidate").unwrap();
    assert!(discovery::catalog(&document).is_err());
}
#[test]
fn same_named_definitions_in_different_components_do_not_overwrite_each_other()
{
    let temporary = tempfile::tempdir().unwrap();
    let mut document = fixture(temporary.path());
    let mut catalog = discovery::catalog(&document).unwrap();
    let mut second = schema();
    second["definitions"]["Shared"]["type"] = json!("integer");
    second["definitions"]["Shared"]
        .as_object_mut()
        .unwrap()
        .remove("minLength");
    catalog.component("other", second).unwrap();
    let mut instance = document["components"][0].clone();
    instance["name"] = json!("other");
    instance["settings"]["greeting"] = json!(17);
    document["components"]
        .as_array_mut()
        .unwrap()
        .push(instance);
    let definition = catalog.compile().unwrap();
    definition.validate(&document).unwrap();
    assert_local_references(definition.schema(), definition.schema());
    document["components"][0]["settings"]["greeting"] = json!(17);
    assert!(definition.validate(&document).is_err());
}
#[test]
fn cli_discovers_candidate_schema_without_running_its_failing_initializer() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let document = fixture(root);
    std::fs::write(root.join("config.json"), document.to_string()).unwrap();
    for arguments in [
        vec!["config", "check", "--config", "config.json"],
        vec!["config", "schema", "--config", "config.json"],
        vec![
            "config",
            "schema",
            "--config",
            "config.json",
            "--component",
            "component.unknown",
        ],
        vec!["config", "docs", "--config", "config.json"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_magumu"))
            .args(arguments)
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CONFIG_HOME", root.join("global"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(!text.contains("PRIVATE_INSTANCE_VALUE"));
        if text.starts_with("# 配置参考") {
            assert!(text.contains("组件返回的问候文字"));
        }
        assert!(!root.join("state").exists());
        assert!(!root.join("home").exists());
    }
}
#[test]
fn backend_options_come_from_backend_code_publication_before_initialization() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let mut document = fixture(root);
    let backend_path = root.join("backend.so");
    std::fs::write(&backend_path, "not an executable module").unwrap();
    let backend = json!({
        "name": "lua-backend",
        "backend": "native",
        "path": backend_path,
        "target": {
            "kind": "backend",
            "language": "lua",
            "version": 2
        }
    });
    let (config, _) = discovery::component_envelope(&backend).unwrap();
    let publication = json!({
        "version": 1,
        "backend": "native",
        "interface": config.interface(),
        "source_sha256":format!("{:x}", Sha256::digest(
            std::fs::read(&backend_path).unwrap())),
        "schema": {
            "description": "Backend 自己的设置。",
            "type": "object",
            "additionalProperties": false
        },
        "backend_options_schema": {
            "description": "此后端的实例选项；重启或实例重载生效。",
            "type": "object",
            "additionalProperties": false,
            "required": ["mode"],
            "properties": {
                "mode": {
                    "description": "后端运行模式。",
                    "type": "string",
                    "enum": ["safe"]
                }
            }
        }
    });
    std::fs::write(
        discovery::publication_path(&backend_path),
        publication.to_string(),
    )
    .unwrap();
    document["components"][0]["backend_options"] = json!({"mode":"safe"});
    document["components"].as_array_mut().unwrap().push(backend);
    let catalog = discovery::catalog(&document).unwrap();
    let compiled = catalog.compile().unwrap();
    compiled.validate(&document).unwrap();
    assert!(catalog.definition("backend.lua.2").is_some());
    assert_local_references(compiled.schema(), compiled.schema());
    document["components"][0]["backend_options"]["mode"] = json!("unsafe");
    assert!(discovery::catalog(&document).is_err());
    document["components"].as_array_mut().unwrap().pop();
    assert!(discovery::catalog(&document).is_err());
}
#[tokio::test]
async fn builtin_readers_preserve_loaded_prompt_source() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let mut bootstrap = Config::demo();
            let mut document = serde_json::to_value(&bootstrap).unwrap();
            document["max_agents"] = json!(2);
            document["roles"][0]
                .as_object_mut()
                .unwrap()
                .remove("system_prompt");
            document["roles"][0]["system_prompt_file"] =
                json!("/trusted/prompt");
            bootstrap.roles[0].system_prompt_file =
                Some("/trusted/prompt".into());
            bootstrap.roles[0].system_prompt =
                "already loaded trusted prompt".into();
            let installed = magumu::configuration::install(&app, &document)
                .await
                .unwrap();
            let configured = installed.bootstrap(bootstrap).await.unwrap();
            assert_eq!(configured.max_agents, 2);
            assert_eq!(
                configured.roles[0].system_prompt,
                "already loaded trusted prompt"
            );
            assert_eq!(
                configured.roles[0].system_prompt_file.as_deref(),
                Some(Path::new("/trusted/prompt"))
            );
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[test]
fn owner_definitions_are_independent_and_unknown_fields_stay_closed() {
    let builtin = Catalog::builtin().unwrap();
    assert!(builtin.definition("agent").is_some());
    assert!(builtin.definition("theme").is_some());
    assert!(builtin.definition("knowledge").is_some());
    let mut document = serde_json::to_value(Config::demo()).unwrap();
    document["unregistered_settings"] = json!({"anything":true});
    assert!(builtin.compile().unwrap().validate(&document).is_err());
}
