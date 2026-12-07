//! 模型层路径、优先级与信任边界；所有文件均位于临时目录。
use composition_compat::ComponentValue;
use magumu::sources::{model_prompts::ModelPrompts, *};
use magumu_context::{PromptInstructionsExt, RUNTIME_RULES};
use magumu_run_controller::runtime_prompt::model_filename;
use proptest::prelude::*;
use std::{fs, path::Path};

fn write(path: &Path, value: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn exact_remote_identity_selects_same_file_across_providers(
        id in "[a-zA-Z0-9_/-]{1,48}",
        text in "[a-zA-Z0-9][a-zA-Z0-9 {}]{0,99}",
    ) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let global = temp.path().join("global");
        fs::create_dir_all(project.join(".git")).unwrap();
        let global_file = global.join("model-prompts").join(model_filename(&id));
        write(&global_file, &text);
        let catalog = ModelPrompts::new(global.clone(),
            ProjectScope::discover(&project, &project, true).unwrap(),
            &ConfigSnapshot::demo()).unwrap();
        let a = catalog.select(&project, "provider-a/alias", &id).unwrap();
        let b = catalog.select(&project, "provider-b/other", &id).unwrap();
        prop_assert_eq!(&a.section, &b.section);
        prop_assert_eq!(&a.section.as_ref().unwrap().text, &text);
        prop_assert!(a.sources.iter().any(|source| source.path == global_file.to_str().unwrap()));
        let project_file = project.join(".magumu/model-prompts").join(model_filename(&id));
        write(&project_file, "project layer");
        let selected = catalog.select(&project, "a/alias", &id).unwrap();
        prop_assert_eq!(selected.section.unwrap().text, "project layer");
        let untrusted = ModelPrompts::new(global,
            ProjectScope::discover(&project, &project, false).unwrap(),
            &ConfigSnapshot::demo()).unwrap();
        let selected = untrusted.select(&project, "a/alias", &id).unwrap();
        prop_assert_eq!(selected.section.unwrap().text, text);
        prop_assert!(selected.sources.iter().any(|source| source.status == "untrusted"));
    }
}

#[test]
fn override_is_relative_to_its_source_and_only_replaces_model_layer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let global = root.join("global");
    let project = root.join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let file = global.join("nested/config.json");
    write(&global.join("nested/model.md"), "explicit model layer");
    let mut config = magumu::configuration::Config::demo();
    config.providers = serde_json::from_value(serde_json::json!([{
        "name": "p",
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9",
        "models": [{
            "name": "alias",
            "model": "gpt-4.1",
            "prompt_file": "model.md",
            "context_length": 32000
        }]
    }]))
    .unwrap();
    write(&file, &serde_json::to_string(&config).unwrap());
    let snapshot = load_config(&ConfigSelection {
        explicit: Some(file),
        environment: None,
        directories: UserDirectories {
            config: global.clone(),
            state: root.join("state"),
            cache: root.join("cache"),
        },
        project: project.clone(),
        project_trusted: true,
    })
    .unwrap();
    let catalog = ModelPrompts::new(
        global,
        ProjectScope::discover(&project, &project, true).unwrap(),
        &snapshot,
    )
    .unwrap();
    let model = &snapshot.config.providers[0].models[0];
    let wire = model.clone().into_value().unwrap();
    assert!(
        matches!(&wire, composition_compat::Value::Record { type_name, .. }
        if type_name == "agent.model_config/v4")
    );
    let decoded = magumu_run_controller::ModelConfig::from_value(wire).unwrap();
    assert_eq!(decoded.prompt_file, model.prompt_file);
    let selection = catalog.select(&project, "p/alias", "gpt-4.1").unwrap();
    let mut prompt =
        magumu_run_controller::PromptInstructions::interactive("role layer");
    prompt.model = selection.section.into_iter().collect();
    let body = prompt.assemble();
    assert!(body.contains("explicit model layer"));
    assert!(body.contains("role layer"));
    assert!(body.contains(RUNTIME_RULES));
    assert!(!body.contains("[模型专属规则：gpt-4.1]"));
}

#[test]
fn unknown_model_and_null_use_automatic_selection() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".git")).unwrap();
    let catalog = ModelPrompts::new(
        temp.path().join("global"),
        ProjectScope::discover(temp.path(), temp.path(), true).unwrap(),
        &ConfigSnapshot::demo(),
    )
    .unwrap();
    let unknown = catalog
        .select(temp.path(), "p/alias", "unknown/id")
        .unwrap();
    assert!(unknown.section.is_none());
    assert!(
        unknown
            .sources
            .iter()
            .all(|source| source.status == "missing")
    );
    let declared: magumu_run_controller::ProviderConfig =
        serde_json::from_value(serde_json::json!({
            "name": "p",
            "adapter": "openai-chat-completions",
            "endpoint": "http://127.0.0.1:9",
            "models": [{
                "model": "gpt-4.1",
                "context_length": 32000,
                "prompt_file": null
            }]
        }))
        .unwrap();
    assert!(declared.models[0].prompt_file.is_none());
    let known = catalog
        .select(temp.path(), "p/alias", &declared.models[0].model)
        .unwrap();
    assert!(known.section.unwrap().source.starts_with("embedded:"));
}

#[test]
fn prompt_file_schema_and_parser_share_strict_nullable_string_boundary() {
    use magumu::configuration::discovery;
    use serde_json::json;
    let mut document =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    document["providers"] = json!([{
        "name": "p",
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9",
        "models": [{"model": "gpt-4.1", "context_length": 32000}]
    }]);
    let catalog = discovery::catalog(&document).unwrap().compile().unwrap();
    assert!(catalog.validate(&document).is_ok());
    for value in [json!(null), json!("model-prompts/model.md")] {
        document["providers"][0]["models"][0]["prompt_file"] = value;
        catalog.validate(&document).unwrap();
        magumu::configuration::Config::parse(&document.to_string()).unwrap();
    }
    for value in [json!(""), json!(42), json!([]), json!({}), json!(true)] {
        document["providers"][0]["models"][0]["prompt_file"] = value;
        assert!(catalog.validate(&document).is_err());
        assert!(
            magumu::configuration::Config::parse(&document.to_string())
                .is_err()
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_and_nonregular_candidate_are_explicit_errors() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let global = temp.path().join("global");
    fs::create_dir_all(project.join(".git")).unwrap();
    let path = project.join(".magumu/model-prompts/model.md");
    let outside = temp.path().join("outside.md");
    write(&outside, "outside");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    symlink(&outside, &path).unwrap();
    let catalog = ModelPrompts::new(
        global,
        ProjectScope::discover(&project, &project, true).unwrap(),
        &ConfigSnapshot::demo(),
    )
    .unwrap();
    let error = catalog.select(&project, "p/m", "model").err().unwrap();
    assert_eq!(error.kind, SourceErrorKind::OutsideTrustedRoot);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let error = catalog.select(&project, "p/m", "model").err().unwrap();
    assert_eq!(error.kind, SourceErrorKind::NotRegularFile);
}
