//! 使用隔离目录与随机来源校验 worktree 批准的失效和恢复。
use magumu::configuration::Config;
use magumu::sources::{
    ConfigSelection, ProjectScope, SourceErrorKind, UserDirectories,
    load_config, trust::Review,
};
use proptest::prelude::*;
use sha2::{Digest, Sha256};
use std::fs;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn invalid_manifest_is_reviewed_before_component_error(
        content in "[a-z]{1,100}",
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let documents = [
            format!(r#"{{"path":"../{content}.lua""#),
            format!(r#"{{"path":"../{content}.lua","path":"other.lua"}}"#),
        ];
        for (index, text) in documents.into_iter().enumerate() {
            let root = temporary.path().join(format!("repo-{index}"));
            let directory = root.join(".magumu");
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("config.jsonc"),
                r#"{"components":[{"path":"module.jsonc"}]}"#).unwrap();
            let manifest = directory.join("module.jsonc");
            fs::write(&manifest, &text).unwrap();
            let code = root.join(format!("{content}.lua"));
            fs::write(&code, &content).unwrap();
            let project = ProjectScope::discover(&root, &root, false).unwrap();
            let state = temporary.path().join(format!("state-{index}"));
            let review = Review::inspect(&project, &state).unwrap();
            prop_assert!(!review.remembered);
            prop_assert!(review.verify(&project).is_ok());
            let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
            prop_assert_eq!(review.changes.len(), 2);
            prop_assert!(review.changes.iter().any(|entry| {
                entry.contains("module.jsonc") && entry.contains(&digest)
            }), "坏清单原字节摘要须保留");
            fs::write(code, format!("{content}!")) .unwrap();
            prop_assert!(review.verify(&project).is_ok());
            let selection = ConfigSelection {
                explicit: None,
                environment: None,
                directories: UserDirectories {
                    config: temporary.path().join("global"),
                    state: state.clone(),
                    cache: temporary.path().join("cache"),
                },
                project: root,
                project_trusted: false,
            };
            let restricted = load_config(&selection).unwrap();
            prop_assert!(restricted.sources.iter()
                .any(|source| source.status == "untrusted"));
            // Manager::load_file 使用此严格入口，随后才准备组件候选。
            let source = fs::read_to_string(manifest).unwrap();
            prop_assert!(Config::parse_document(&source).is_err());
            prop_assert!(!Review::inspect(&project, &state)
                .unwrap().remembered);
        }
    }

    #[test]
    fn invalid_configuration_is_reviewed_before_formal_error(
        content in "[a-z]{1,100}",
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let documents = [
            format!(r#"{{"components":[{{"path":"../{content}.lua"}}]"#),
            r#"{"components":[],"components":[]}"#.to_owned(),
            format!(r#"{{"unknown_{content}":true}}"#),
            r#"{"components":null}"#.to_owned(),
        ];
        for (index, text) in documents.into_iter().enumerate() {
            let root = temporary.path().join(format!("repo-{index}"));
            fs::create_dir_all(root.join(".magumu")).unwrap();
            let path = root.join(".magumu/config.jsonc");
            fs::write(&path, "{}").unwrap();
            let project = ProjectScope::discover(&root, &root, false).unwrap();
            let state = temporary.path().join(format!("state-{index}"));
            Review::inspect(&project, &state).unwrap().remember(&project)
                .unwrap();
            fs::write(&path, &text).unwrap();
            fs::write(root.join(format!("{content}.lua")), &content).unwrap();
            let review = Review::inspect(&project, &state).unwrap();
            prop_assert!(!review.remembered);
            prop_assert!(review.verify(&project).is_ok());
            let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
            prop_assert_eq!(review.changes.len(), 1);
            prop_assert!(review.changes[0].contains(&digest));
            let selection = ConfigSelection {
                explicit: None,
                environment: None,
                directories: UserDirectories {
                    config: temporary.path().join("global"),
                    state: state.clone(),
                    cache: temporary.path().join("cache"),
                },
                project: root,
                project_trusted: true,
            };
            let error = load_config(&selection).unwrap_err();
            let expected = if index < 2 {
                SourceErrorKind::InvalidJson
            } else {
                SourceErrorKind::InvalidConfig
            };
            prop_assert_eq!(error.kind, expected);
            // 装配失败沿失败路径结束，原持久批准仍只对应旧配置。
            prop_assert!(!Review::inspect(&project, &state)
                .unwrap().remembered);
        }
    }

    #[test]
    fn unrelated_options_path_stays_outside_review(name in "[a-z]{2,20}") {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        fs::create_dir_all(root.join(".magumu")).unwrap();
        let external = temporary.path().join(name);
        fs::write(&external, "unrelated").unwrap();
        let document = serde_json::json!({
            "providers": [{"options": {"path": external}, "models": []}],
            "components": [{"options": {"path": external}}],
        });
        fs::write(root.join(".magumu/config.json"), document.to_string())
            .unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review = Review::inspect(&project, &temporary.path().join("state"))
            .unwrap();
        let external_reviewed = review.changes.iter().any(|entry| {
            entry.contains(external.to_str().unwrap())
        });
        prop_assert!(!external_reviewed);
        fs::write(external, "changed unrelated").unwrap();
        prop_assert!(review.verify(&project).is_ok());
    }
    #[test]
    fn revoked_lease_cannot_resurrect_record(name in "[a-z]{2,20}") {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join(name);
        fs::create_dir_all(&root).unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let state = temporary.path().join("state");
        Review::inspect(&project, &state).unwrap().remember(&project)
            .unwrap();
        let mut first = Review::inspect(&project, &state).unwrap();
        first.bind_persistent(true);
        let once = Review::inspect(&project, &state).unwrap();
        let revoker = Review::inspect(&project, &state).unwrap();
        revoker.revoke().unwrap();
        prop_assert!(first.verify(&project).is_err());
        prop_assert!(first.remember(&project).is_err());
        prop_assert!(once.verify(&project).is_ok());
        prop_assert!(!Review::inspect(&project, &state).unwrap().remembered);

        let mut pending = Review::inspect(&project, &state).unwrap();
        pending.bind_persistent(true);
        revoker.revoke().unwrap();
        prop_assert!(pending.remember(&project).is_err());
    }
    #[test]
    fn approval_binds_identity_and_incremental_sources(
        content in "[a-zA-Z0-9]{1,100}", added in "[a-z]{1,40}"
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let state = temporary.path().join("state");
        fs::create_dir_all(root.join(".magumu")).unwrap();
        fs::write(root.join("AGENTS.md"), &content).unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review = Review::inspect(&project, &state).unwrap();
        prop_assert!(!review.remembered);
        review.remember(&project).unwrap();
        prop_assert!(Review::inspect(&project, &state).unwrap().remembered);

        let config = root.join(".magumu/config.json");
        fs::write(&config, serde_json::json!({"name": added}).to_string())
            .unwrap();
        let changed = Review::inspect(&project, &state).unwrap();
        prop_assert!(!changed.remembered);
        prop_assert!(changed.changes.iter().any(|s| s.contains("config.json")));
        prop_assert!(review.verify(&project).is_err());
        changed.remember(&project).unwrap();
        prop_assert!(Review::inspect(&project, &state).unwrap().remembered);

        let moved = temporary.path().join("old");
        fs::rename(&root, &moved).unwrap();
        fs::create_dir_all(root.join(".magumu")).unwrap();
        fs::write(root.join("AGENTS.md"), content).unwrap();
        let replaced = Review::inspect(&project, &state).unwrap();
        prop_assert!(!replaced.remembered);
        prop_assert!(replaced.changes.iter().any(|s| s.contains("身份")));
        replaced.revoke().unwrap();
        prop_assert!(!Review::inspect(&project, &state).unwrap().remembered);
    }

    #[test]
    fn approval_is_scoped_to_worktree(name in "[a-z]{2,20}") {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join(&name)).unwrap();
        let first = ProjectScope::discover(&root, &root, false).unwrap();
        let nested = root.join(name);
        let second = ProjectScope::discover(&nested, &nested, false).unwrap();
        let state = temporary.path().join("state");
        Review::inspect(&first, &state).unwrap().remember(&first).unwrap();
        prop_assert!(!Review::inspect(&second, &state).unwrap().remembered);
    }

    #[test]
    fn referenced_code_changes_require_review(content in "[a-z]{1,100}") {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        fs::create_dir_all(root.join(".magumu")).unwrap();
        fs::write(root.join(".magumu/config.jsonc"),
            r#"{"components":[{"path":"../module.lua"}]}"#).unwrap();
        fs::write(root.join("module.lua"), &content).unwrap();
        let state = temporary.path().join("state");
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let reviewed = Review::inspect(&project, &state).unwrap();
        reviewed.remember(&project).unwrap();
        fs::write(root.join("module.lua"), format!("{content}!")) .unwrap();
        prop_assert!(reviewed.verify(&project).is_err());
        let changed = Review::inspect(&project, &state).unwrap();
        prop_assert!(!changed.remembered);
        prop_assert!(changed.changes.iter().any(|s| s.contains("module.lua")));
    }

    #[test]
    fn instruction_edits_preserve_startup_approval(
        content in "[a-zA-Z0-9]{1,100}",
        extension in "[a-z]{2,12}",
        existing_config in any::<bool>(),
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        let workspace = root.join("worktree");
        let state = temporary.path().join("state");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        if existing_config {
            fs::create_dir(root.join(".magumu")).unwrap();
            let document = serde_json::json!({
                "roles": [{
                    "system_prompt_file": format!("AGENTS.{extension}"),
                }],
                "providers": [{"models": [{
                    "prompt_file": format!("APPEND_SYSTEM.{extension}"),
                }]}],
            });
            fs::write(root.join(".magumu/config.json"), document.to_string())
                .unwrap();
        }
        let project = ProjectScope::discover(
            &workspace, &workspace, false,
        ).unwrap();
        let review = Review::inspect(&project, &state).unwrap();
        review.remember(&project).unwrap();
        let approved = Review::inspect(&project, &state).unwrap();
        prop_assert!(approved.remembered);
        for directory in [
            root.clone(), workspace, root.join(".magumu"),
            root.join(".magumu/nested"),
        ] {
            fs::create_dir_all(&directory).unwrap();
            for extension in [
                "md", "markdown", "mdown", "mkdn", "org", &extension,
            ] {
                for stem in ["AGENTS", "APPEND_SYSTEM"] {
                    let path = directory.join(format!("{stem}.{extension}"));
                    fs::write(&path, &content).unwrap();
                    prop_assert!(approved.verify(&project).is_ok());
                    prop_assert!(Review::inspect(&project, &state)
                        .unwrap().remembered);
                    fs::write(&path, format!("{content}!")) .unwrap();
                    prop_assert!(approved.verify(&project).is_ok());
                    prop_assert!(Review::inspect(&project, &state)
                        .unwrap().remembered);
                    fs::remove_file(&path).unwrap();
                    prop_assert!(approved.verify(&project).is_ok());
                    prop_assert!(Review::inspect(&project, &state)
                        .unwrap().remembered);
                }
            }
        }
    }

    #[test]
    fn unreferenced_project_files_preserve_approval(
        content in "[a-z]{1,100}",
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        fs::create_dir_all(root.join(".magumu")).unwrap();
        fs::write(root.join(".magumu/config.json"), "{}").unwrap();
        let state = temporary.path().join("state");
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review = Review::inspect(&project, &state).unwrap();
        review.remember(&project).unwrap();
        fs::write(root.join(".magumu/unused.lua"), content).unwrap();
        prop_assert!(review.verify(&project).is_ok());
        prop_assert!(Review::inspect(&project, &state).unwrap().remembered);
    }

    #[test]
    fn manifest_code_changes_require_review(content in "[a-z]{1,100}") {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("repo");
        let directory = root.join(".magumu");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("config.jsonc"),
            r#"{"components":[{"path":"module.jsonc"}]}"#).unwrap();
        fs::write(directory.join("module.jsonc"),
            r#"{"path":"../module.lua"}"#).unwrap();
        let code = root.join("module.lua");
        fs::write(&code, &content).unwrap();
        let state = temporary.path().join("state");
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review = Review::inspect(&project, &state).unwrap();
        review.remember(&project).unwrap();
        fs::write(code, format!("{content}!")) .unwrap();
        prop_assert!(review.verify(&project).is_err());
        prop_assert!(!Review::inspect(&project, &state).unwrap().remembered);
    }
}
