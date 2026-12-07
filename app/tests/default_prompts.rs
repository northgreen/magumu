//! 编译内嵌中文模板、严格默认角色引用及用户覆盖的独立回归。
use magumu::configuration::Config;
use magumu_context::{PromptInstructionsExt, RUNTIME_RULES};
use magumu_run_controller::{Error, PromptInstructions};
use serde_json::json;

#[test]
fn embedded_templates_are_stable_and_keep_role_permissions() {
    let first = Config::demo();
    let second = Config::demo();
    for (role, other) in first.roles.iter().zip(&second.roles) {
        assert_eq!(role.system_prompt, other.system_prompt);
        let prompt = PromptInstructions::for_role(role).assemble();
        assert!(RUNTIME_RULES.contains("工具输出"));
        assert!(RUNTIME_RULES.contains("资源"));
        assert_eq!(prompt.matches(RUNTIME_RULES).count(), 1);
        assert!(prompt.contains(&role.system_prompt));
        assert!(role.system_prompt_file.is_none());
        assert!(!role.system_prompt.contains("/tmp/"));
        assert!(!role.system_prompt.contains("/home/"));
        assert!(!role.system_prompt.contains("{{"));
    }
    assert!(first.roles[0].system_prompt.contains("修改前理解"));
    let reviewer = &first.roles[1];
    assert!(reviewer.system_prompt.contains("保持只读"));
    assert!(!reviewer.write);
    assert!(!reviewer.execute);
    assert!(!reviewer.manage);
}

#[test]
fn default_role_is_an_exact_existing_name_and_independent_of_model() {
    let mut config = Config::demo();
    assert_eq!(config.default_role().unwrap().name, "implementer");
    config.default_role = Some("reviewer".into());
    config.default_model = Some("local/small".into());
    config.validate().unwrap();
    assert_eq!(config.default_role().unwrap().name, "reviewer");
    assert_eq!(config.default_model.as_deref(), Some("local/small"));
    for name in ["missing", "", " reviewer", "Reviewer"] {
        config.default_role = Some(name.into());
        assert!(matches!(config.validate(), Err(Error::Configuration(ref e))
            if e.starts_with("/default_role:")));
    }
}

#[test]
fn custom_roles_and_override_keep_their_original_prompt_semantics() {
    let document = json!({
        "roles": [{
            "name": "custom",
            "system_prompt": "用户内联覆盖",
            "tools": []
        }],
        "providers": [],
        "default_role": "custom"
    });
    let config = Config::parse(&document.to_string()).unwrap();
    assert_eq!(config.default_role().unwrap().system_prompt, "用户内联覆盖");
    let mut both = document;
    both["roles"][0]["system_prompt_file"] = json!("missing.md");
    assert!(Config::parse(&both.to_string()).is_err());
    both["roles"][0]
        .as_object_mut()
        .unwrap()
        .remove("system_prompt");
    assert!(Config::parse(&both.to_string()).is_ok());
    both["default_role"] = json!("missing");
    assert!(Config::parse(&both.to_string()).is_err());
}

#[test]
fn empty_inline_prompt_still_conflicts_with_file_source() {
    let document = json!({
        "roles": [{
            "name": "custom",
            "system_prompt": "",
            "system_prompt_file": "missing.md",
            "tools": []
        }],
        "providers": [],
        "default_role": "custom"
    });
    assert!(matches!(
        Config::parse(&document.to_string()),
        Err(Error::Configuration(ref message))
            if message.contains("角色提示词来源冲突")
    ));
}

#[test]
fn file_override_is_relative_and_missing_file_still_errors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.json");
    let document = json!({
        "roles": [{
            "name": "custom",
            "system_prompt_file": "rules.md",
            "tools": []
        }],
        "providers": [],
        "default_role": "custom"
    });
    std::fs::write(&path, document.to_string()).unwrap();
    assert!(Config::load(&path).is_err());
    let source = temp.path().join("rules.md");
    std::fs::write(&source, "用户文件覆盖").unwrap();
    let config = Config::load(&path).unwrap();
    assert_eq!(config.default_role().unwrap().system_prompt, "用户文件覆盖");
    // 声明仍为相对路径，加载后保留按配置来源解析的绝对路径。
    assert_eq!(
        config.default_role().unwrap().system_prompt_file.as_deref(),
        Some(source.as_path())
    );
}
