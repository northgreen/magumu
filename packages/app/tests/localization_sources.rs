//! 本地化路径沿用真实配置分层；合成HOME之外的文件不参与测试。
use magumu::sources::{
    self, ConfigSelection, SourceErrorKind, UserDirectories,
};
use magumu_i18n::{Locale, Settings};
use serde_json::json;
use std::{fs, path::Path};

fn selection(root: &Path) -> ConfigSelection {
    ConfigSelection {
        explicit: None,
        environment: None,
        directories: UserDirectories {
            config: root.join("global"),
            state: root.join("state"),
            cache: root.join("cache"),
        },
        project: root.join("project"),
        project_trusted: true,
    }
}

fn write(path: &Path, value: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

#[test]
fn resource_paths_follow_the_layer_that_declared_the_array() {
    let directory = tempfile::tempdir().unwrap();
    let selection = selection(directory.path());
    let global = selection.directories.config.join("config.json");
    let project = selection.project.join(".magumu/config.json");
    write(
        &global,
        &json!({"localization": {
            "language": "en-US",
            "resources": [{"namespace":"ui", "language":"en-US", "path":"words.ftl"}]
        }})
        .to_string(),
    );
    write(
        &selection.directories.config.join("words.ftl"),
        "no-agent = Choose an agent\n",
    );
    write(&project, r#"{"localization":{"language":"zh-CN"}}"#);

    let loaded = sources::load_config(&selection).unwrap();
    let settings: Settings =
        serde_json::from_value(loaded.document["localization"].clone())
            .unwrap();
    assert_eq!(settings.language, Locale::Chinese);
    assert!(
        settings.resources[0]
            .path
            .starts_with(&selection.directories.config)
    );
    let resources = sources::localization::load(&loaded, &settings).unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(
        resources[0].resources[0].text,
        "no-agent = Choose an agent\n"
    );

    // 只有显示配置改变；agent的角色、模型与提示词DTO保持原样。
    write(&project, r#"{"localization":{"language":"en-US"}}"#);
    let changed = sources::load_config(&selection).unwrap();
    assert_eq!(loaded.config.localization.language, Locale::Chinese);
    assert_eq!(changed.config.localization.language, Locale::English);
    assert_eq!(
        serde_json::to_value(&loaded.config.agent).unwrap(),
        serde_json::to_value(&changed.config.agent).unwrap()
    );
}

#[test]
fn malformed_ftl_is_rejected_even_when_the_component_namespace_is_inactive() {
    let directory = tempfile::tempdir().unwrap();
    let selection = selection(directory.path());
    let configuration = selection.directories.config.join("config.json");
    write(
        &configuration,
        &json!({"localization":{"resources":[{
            "namespace":"not-loaded", "language":"en-US", "path":"broken.ftl"
        }]}})
        .to_string(),
    );
    write(
        &selection.directories.config.join("broken.ftl"),
        "message = {",
    );
    let loaded = sources::load_config(&selection).unwrap();
    let settings: Settings =
        serde_json::from_value(loaded.document["localization"].clone())
            .unwrap();
    assert_eq!(
        sources::localization::load(&loaded, &settings)
            .unwrap_err()
            .kind,
        SourceErrorKind::InvalidConfig
    );
}

#[cfg(unix)]
#[test]
fn translation_symlinks_cannot_escape_the_approved_configuration_root() {
    let directory = tempfile::tempdir().unwrap();
    let selection = selection(directory.path());
    write(&selection.directories.config.join("config.json"), &json!({
        "localization":{"resources":[{"namespace":"ui", "language":"en-US", "path":"escape.ftl"}]}
    }).to_string());
    let outside = directory.path().join("outside.ftl");
    write(&outside, "no-agent = Outside\n");
    std::os::unix::fs::symlink(
        &outside,
        selection.directories.config.join("escape.ftl"),
    )
    .unwrap();
    let loaded = sources::load_config(&selection).unwrap();
    let settings: Settings =
        serde_json::from_value(loaded.document["localization"].clone())
            .unwrap();
    assert!(sources::localization::load(&loaded, &settings).is_err());
}
