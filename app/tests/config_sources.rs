//! 全部目录均为合成 fixture，不改进程环境，不读取真实 HOME。
use magumu::sources::*;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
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

#[test]
fn default_role_resolves_after_layered_role_replacement_and_null_reset() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    let global = selection.directories.config.join("config.json");
    let project = selection.project.join(".magumu/config.json");
    write(&global, r#"{"default_role":"project-reader"}"#);
    write(
        &project,
        r#"{"roles":[{
            "name":"project-reader","system_prompt":"规则","tools":[]
        }]}"#,
    );
    let loaded = load_config(&selection).unwrap();
    assert_eq!(loaded.config.default_role().unwrap().name, "project-reader");
    assert!(loaded.winners["/default_role"].ends_with("global/config.json"));
    write(&project, r#"{"default_role":null}"#);
    let loaded = load_config(&selection).unwrap();
    assert_eq!(loaded.config.default_role().unwrap().name, "implementer");
    write(&project, r#"{}"#);
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidConfig
    );
    write(&global, r#"{"default_role":3}"#);
    write(&project, r#"{"default_role":null}"#);
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidConfig
    );
}

#[test]
fn reviewer_example_preserves_read_only_knowledge_access() {
    let role: magumu_run_controller::Role =
        serde_json::from_str(include_str!("../roles/reviewer.json")).unwrap();
    // 文件示例与内置角色共享只读边界，不通过写权限开放读取。
    let defaults = magumu::configuration::Config::demo();
    let builtin = defaults
        .roles
        .iter()
        .find(|candidate| candidate.name == role.name)
        .unwrap();
    for reader in [&role, builtin] {
        assert!(!reader.write);
        assert!(!reader.execute);
        assert!(!reader.manage);
        for tool in ["ctx_memory", "ctx_note", "ctx_search", "ctx_expand"] {
            assert!(reader.tools.iter().any(|name| name == tool));
            assert_eq!(
                reader.tools.iter().filter(|name| *name == tool).count(),
                1
            );
        }
    }
}

#[test]
fn automatic_layers_replace_arrays_and_track_winners() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    write(
        &selection.directories.config.join("config.json"),
        r#"{
        "max_steps": 7,
        "roles": [{"name":"global", "system_prompt":"global", "tools":["fs.read"]}]
    }"#,
    );
    write(
        &selection.project.join(".magumu/config.json"),
        r#"{
        "roles": [{"name":"local", "system_prompt":"local", "tools":[]}]
    }"#,
    );
    let loaded = load_config(&selection).unwrap();
    assert_eq!(loaded.config.max_steps, Some(7));
    assert_eq!(loaded.config.roles.len(), 1);
    assert_eq!(loaded.config.roles[0].name, "local");
    assert!(loaded.config.roles[0].tools.is_empty());
    assert!(loaded.winners["/roles"].ends_with(".magumu/config.json"));
    assert!(loaded.winners["/max_steps"].ends_with("global/config.json"));
}

#[test]
fn theme_assignments_replace_atomically_across_trusted_layers() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    write(
        &selection.directories.config.join("config.json"),
        r##"{
        "theme": {"theme":"mocha", "color_mode":"16", "overrides": {
            "palette":{"custom":"#123456"},
            "groups":{"diagram.text":{
                "kind":"style", "foreground":"custom", "add":["bold"]
            }}
        }}
    }"##,
    );
    write(
        &selection.project.join(".magumu/config.json"),
        r#"{
        "theme":{"overrides":{"groups":{
            "diagram.text":{"kind":"link","group":"ui.text"}
        }}}
    }"#,
    );
    let loaded = load_config(&selection).unwrap();
    let theme = serde_json::to_value(loaded.config.theme).unwrap();
    assert_eq!(theme["theme"], "mocha");
    assert_eq!(theme["color_mode"], "16");
    assert_eq!(theme["overrides"]["palette"]["custom"], "#123456");
    assert_eq!(
        theme["overrides"]["groups"]["diagram.text"],
        json!({"kind":"link","group":"ui.text"})
    );
    assert!(
        loaded.winners["/theme/overrides/groups/diagram.text"]
            .ends_with(".magumu/config.json")
    );
    assert!(
        !loaded
            .winners
            .keys()
            .any(|key| key.starts_with("/theme/overrides/groups/diagram.text/"))
    );
}

#[test]
fn intermediate_layers_check_shape_and_final_layer_checks_cross_field_invariants()
 {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    let global = selection.directories.config.join("config.json");
    let local = selection.project.join(".magumu/config.json");
    write(&global, r#"{"roles":[]}"#);
    write(
        &local,
        r#"{"roles":[{"name":"r","system_prompt":"r","tools":[]}]}"#,
    );
    assert_eq!(load_config(&selection).unwrap().config.roles.len(), 1);
    write(&global, r#"{"roles":null}"#);
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidConfig
    );
    write(&global, r#"{"version":1}"#);
    write(&local, r#"{}"#);
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::RemovedConfigVersion
    );
}
#[test]
fn schema_range_errors_in_lower_layer_cannot_be_hidden_by_project_override() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    write(
        &selection.directories.config.join("config.json"),
        r#"{"max_steps":0}"#,
    );
    write(
        &selection.project.join(".magumu/config.json"),
        r#"{"max_steps":32}"#,
    );
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidConfig
    );
}
#[test]
fn explicit_cli_then_environment_each_select_one_file() {
    let temp = tempfile::tempdir().unwrap();
    let mut selection = selection(temp.path());
    write(
        &selection.directories.config.join("config.json"),
        "not json",
    );
    write(&selection.project.join(".magumu/config.json"), "not json");
    let mut config =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    config["max_steps"] = json!(13);
    let explicit = temp.path().join("explicit/config.json");
    write(&explicit, &config.to_string());
    selection.environment = Some(explicit.clone());
    assert_eq!(load_config(&selection).unwrap().config.max_steps, Some(13));
    selection.explicit = Some(temp.path().join("missing.json"));
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::Missing
    );
    selection.explicit = Some(explicit);
    assert_eq!(
        load_config(&selection)
            .unwrap()
            .sources
            .iter()
            .filter(|s| s.status == "loaded")
            .count(),
        1
    );
}
#[test]
fn untrusted_project_is_never_read_or_allowed_to_grant_trust() {
    let temp = tempfile::tempdir().unwrap();
    let mut selection = selection(temp.path());
    selection.project_trusted = false;
    write(
        &selection.project.join(".magumu/config.json"),
        "{\"trusted\":true, invalid",
    );
    let loaded = load_config(&selection).unwrap();
    assert_eq!(loaded.config.max_steps, Some(32));
    assert_eq!(loaded.sources.last().unwrap().status, "untrusted");
    selection.project_trusted = true;
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidJson
    );
}
#[test]
fn strict_layers_reject_null_unknown_duplicate_and_bad_version() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    let path = selection.directories.config.join("config.json");
    for text in [
        r#"{"roles":null}"#,
        r#"{"roles":[]}"#,
        r#"{"providers":null}"#,
        r#"{"typo":1}"#,
        r#"{"max_agents":0}"#,
        r#"{"roles":[{"name":"r","system_prompt":"r","tools":[],"typo":1}]}"#,
    ] {
        write(&path, text);
        assert_eq!(
            load_config(&selection).unwrap_err().kind,
            SourceErrorKind::InvalidConfig,
            "{text}"
        );
    }
    for version in [1, 2] {
        write(&path, &json!({"version": version}).to_string());
        assert_eq!(
            load_config(&selection).unwrap_err().kind,
            SourceErrorKind::RemovedConfigVersion
        );
    }
    write(&path, r#"{"max_steps":1,"max_steps":2}"#);
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidJson
    );
    assert!(
        magumu::configuration::Config::parse_document(
            r#"{"options":{"token":1,"token":2}}"#
        )
        .is_err()
    );
    assert!(
        magumu::configuration::Config::parse_document(
            r#"{"a":[{"k":1,"k":2}]}"#
        )
        .is_err()
    );
}
#[test]
fn relative_prompt_uses_winning_file_and_symlink_cannot_escape() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    write(
        &selection.directories.config.join("prompt.md"),
        "global prompt",
    );
    write(
        &selection.directories.config.join("config.json"),
        r#"{
        "roles":[{"name":"r","system_prompt_file":"prompt.md","tools":[]}]
    }"#,
    );
    assert_eq!(
        load_config(&selection).unwrap().config.roles[0].system_prompt,
        "global prompt"
    );
    write(
        &selection.project.join(".magumu/prompt.md"),
        "project prompt",
    );
    write(
        &selection.project.join(".magumu/config.json"),
        r#"{
        "roles":[{"name":"r","system_prompt_file":"prompt.md","tools":[]}]
    }"#,
    );
    assert_eq!(
        load_config(&selection).unwrap().config.roles[0].system_prompt,
        "project prompt"
    );
    #[cfg(unix)]
    {
        let target = temp.path().join("external.md");
        write(&target, "never load");
        let path = selection.project.join(".magumu/prompt.md");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
        assert_eq!(
            load_config(&selection).unwrap_err().kind,
            SourceErrorKind::OutsideTrustedRoot
        );
    }
}
#[test]
fn nullable_timeout_is_not_inheritance_and_nested_options_are_open() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    let provider = json!({
        "providers": [{
            "name":"local",
            "adapter":"chat_completions",
            "endpoint":"http://127.0.0.1:1",
            "timeouts":{"read_idle_ms":null},
            "options":{"custom":true},
            "models":[{
                "name":"m",
                "model":"m",
                "context_length":32768
            }]
        }]
    });
    write(
        &selection.directories.config.join("config.json"),
        &provider.to_string(),
    );
    let loaded = load_config(&selection).unwrap();
    assert!(loaded.config.providers[0].timeouts.read_idle_ms.is_none());
    assert!(loaded.config.providers[0].timeouts.connect_ms.is_some());
}
#[test]
fn platform_roots_are_separate_and_xdg_is_absolute_and_lazy() {
    let env = |key: &str| match key {
        "HOME" => Some("/isolated/home".into()),
        "XDG_STATE_HOME" => Some("/isolated/state".into()),
        _ => None,
    };
    let dirs = UserDirectories::resolve(Platform::Unix, env).unwrap();
    assert_eq!(dirs.config, PathBuf::from("/isolated/home/.config/magumu"));
    assert_eq!(dirs.state, PathBuf::from("/isolated/state/magumu"));
    let mac = UserDirectories::resolve(Platform::MacOs, env).unwrap();
    assert!(mac.state.ends_with("Application Support/magumu/state"));
    let win = UserDirectories::resolve(Platform::Windows, |key| match key {
        "APPDATA" => Some("/roaming".into()),
        "LOCALAPPDATA" => Some("/local".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(win.config, PathBuf::from("/roaming/magumu"));
    assert_eq!(win.state, PathBuf::from("/local/magumu/state"));
    let no_home = UserDirectories::resolve(Platform::Unix, |key| {
        key.starts_with("XDG_").then(|| "/all-xdg".into())
    })
    .unwrap();
    assert_eq!(no_home.cache, PathBuf::from("/all-xdg/magumu"));
    assert!(
        UserDirectories::resolve(Platform::Unix, |key| match key {
            "HOME" => Some("/home".into()),
            "XDG_CONFIG_HOME" => Some("relative".into()),
            _ => None,
        })
        .is_err()
    );
}
#[test]
fn new_directories_are_private_existing_modes_and_history_are_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let selection = selection(temp.path());
    selection.directories.create().unwrap();
    let legacy = temp.path().join("legacy");
    write(&legacy.join("session.jsonl"), "history");
    assert_eq!(
        selection.directories.legacy_state(&legacy),
        Some(legacy.clone())
    );
    assert_eq!(
        fs::read_to_string(legacy.join("session.jsonl")).unwrap(),
        "history"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        assert_eq!(
            fs::metadata(&selection.directories.state).unwrap().mode() & 0o777,
            0o700
        );
        fs::set_permissions(
            &selection.directories.state,
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        selection.directories.create().unwrap();
        assert_eq!(
            fs::metadata(&selection.directories.state).unwrap().mode() & 0o777,
            0o755
        );
    }
}
