//! 使用隔离目录与随机来源校验 worktree 批准的失效和恢复。
use magumu::sources::{ProjectScope, trust::Review};
use proptest::prelude::*;
use std::fs;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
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
        fs::write(root.join(".magumu/config.json"), document.to_string()).unwrap();
        let project = ProjectScope::discover(&root, &root, false).unwrap();
        let review = Review::inspect(&project, &temporary.path().join("state")).unwrap();
        prop_assert!(!review.changes.iter().any(|entry| entry.contains(external.to_str().unwrap())));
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
        Review::inspect(&project, &state).unwrap().remember(&project).unwrap();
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

        fs::write(root.join(".magumu/extra.json"), added).unwrap();
        let changed = Review::inspect(&project, &state).unwrap();
        prop_assert!(!changed.remembered);
        prop_assert!(changed.changes.iter().any(|s| s.contains("extra.json")));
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
        let changed = Review::inspect(&project, &state).unwrap();
        prop_assert!(!changed.remembered);
        prop_assert!(changed.changes.iter().any(|s| s.contains("module.lua")));
    }
}
