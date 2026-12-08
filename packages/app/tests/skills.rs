//! 技能发现、信任、冻结快照及双命令入口的合成文件测试。
use magumu::sources::{
    ProjectScope, SourceErrorKind,
    skills::{self, Settings, SkillCatalog},
};
use std::{fs, path::Path};

fn put(path: &Path, name: &str, desc: &str, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: {name}\ndescription: {desc}\n---\n{body}"),
    )
    .unwrap();
}
fn catalog(global: &Path, project: &Path, trusted: bool) -> SkillCatalog {
    SkillCatalog::open(
        global.into(),
        ProjectScope::discover(project, project, trusted).unwrap(),
        Settings::default(),
    )
    .unwrap()
}
#[test]
fn sorted_metadata_conflicts_dedup_and_body_are_separate() {
    let temp = tempfile::tempdir().unwrap();
    let global = temp.path().join("global");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let alpha = global.join("skills/a/SKILL.md");
    put(
        &global.join("skills/z/SKILL.md"),
        "zeta",
        "last",
        "PRIVATE_Z",
    );
    put(&alpha, "alpha", "first", "PRIVATE_A");
    put(
        &project.join(".magumu/skills/a/SKILL.md"),
        "alpha",
        "project",
        "SHADOW",
    );
    let store = catalog(&global, &project, true);
    let old = store.snapshot();
    assert_eq!(
        old.skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "zeta"]
    );
    assert_eq!(old.conflicts.len(), 1);
    assert!(old.conflicts[0].contains(".magumu/skills"));
    assert!(!old.system().contains("PRIVATE"));
    assert!(old.system().contains(alpha.to_str().unwrap()));
    let expanded = store
        .expand("alpha", old.generation, "  --x 'a b'\n尾部 ")
        .unwrap();
    assert!(expanded.contains("PRIVATE_A"));
    assert!(expanded.contains("参数原文：\n  --x 'a b'\n尾部 \n"));
    assert!(expanded.contains("相对路径基准："));
    assert!(!expanded.contains("description:"));
    put(&alpha, "alpha", "first", "BODY_CHANGED");
    store.reload().unwrap();
    assert_eq!(old.system(), store.snapshot().system());
    assert_eq!(
        store.expand("alpha", old.generation, "").unwrap_err().kind,
        SourceErrorKind::StaleSkill
    );
    put(&alpha, "alpha", "new metadata", "BODY_CHANGED");
    assert_eq!(
        store
            .expand("alpha", store.snapshot().generation, "")
            .unwrap_err()
            .kind,
        SourceErrorKind::SkillChanged
    );
    fs::write(&alpha, "---\nname: broken\n---\n").unwrap();
    let frozen = store.snapshot();
    assert_eq!(
        store.reload().unwrap_err().kind,
        SourceErrorKind::InvalidFrontmatter
    );
    assert!(std::rc::Rc::ptr_eq(&frozen, &store.snapshot()));
}
#[test]
fn trust_revocation_and_other_worktrees_exclude_project_skills() {
    let temp = tempfile::tempdir().unwrap();
    let global = temp.path().join("global");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    put(
        &global.join("skills/g/SKILL.md"),
        "global",
        "global",
        "GLOBAL_BODY",
    );
    put(
        &project.join(".magumu/skills/p/SKILL.md"),
        "project",
        "project",
        "PROJECT_BODY",
    );
    assert_eq!(catalog(&global, &project, false).snapshot().skills.len(), 1);
    let store = catalog(&global, &project, true);
    let old = store.snapshot();
    assert_eq!(old.skills.len(), 2);
    let other = temp.path().join("other");
    fs::create_dir_all(other.join(".git")).unwrap();
    assert_eq!(store.snapshot_for(&other).unwrap().skills.len(), 1);
    store.revoke_project().unwrap();
    assert_eq!(store.snapshot().skills.len(), 1);
    assert_eq!(old.skills.len(), 2);
    assert!(
        store
            .expand("project", store.snapshot().generation, "")
            .is_err()
    );
}
#[test]
fn metadata_limits_duplicate_yaml_and_explicit_only() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let path = temp.path().join("global/skills/a/SKILL.md");
    put(&path, "alpha", "description", "body");
    let global = temp.path().join("global");
    let scope = ProjectScope::discover(&project, &project, true).unwrap();
    for text in [
        "---\nname: a\nname: b\ndescription: desc\n---\nbody",
        "---\nname: a\ndescription: desc\ndisable-model-invocation: yes\n---\n",
        "---\nname: a\ndescription: desc\npath: /outside/SKILL.md\n---\n",
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(
            SkillCatalog::open(
                global.clone(),
                scope.clone(),
                Settings::default()
            )
            .err()
            .unwrap()
            .kind,
            SourceErrorKind::InvalidFrontmatter
        );
    }
    fs::write(
        &path,
        "---\nname: private\ndescription: explicit\ndisable-model-invocation: true\n---\nPRIVATE",
    )
    .unwrap();
    let store = catalog(&global, &project, true);
    assert!(store.snapshot().system().is_empty());
    assert!(
        store
            .expand("private", 1, "args")
            .unwrap()
            .contains("PRIVATE")
    );
    fs::write(&path, "x".repeat(magumu::sources::FILE_LIMIT + 1)).unwrap();
    assert_eq!(store.reload().unwrap_err().kind, SourceErrorKind::TooLarge);
}
#[cfg(unix)]
#[test]
fn symlink_dedup_loops_escape_and_root_escape() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let global = temp.path().join("global");
    let root = global.join("skills");
    put(&root.join("a/SKILL.md"), "alpha", "desc", "body");
    symlink(root.join("a"), root.join("alias")).unwrap();
    symlink(&root, root.join("loop")).unwrap();
    let store = catalog(&global, &project, true);
    assert_eq!(store.snapshot().skills.len(), 1);
    assert!(store.snapshot().conflicts.is_empty());
    let outside = temp.path().join("outside");
    put(&outside.join("SKILL.md"), "outside", "desc", "secret");
    symlink(&outside, root.join("escape")).unwrap();
    assert_eq!(
        store.reload().unwrap_err().kind,
        SourceErrorKind::OutsideTrustedRoot
    );
    fs::create_dir_all(project.join(".magumu")).unwrap();
    symlink(&outside, project.join(".magumu/skills")).unwrap();
    fs::remove_file(root.join("escape")).unwrap();
    assert_eq!(
        SkillCatalog::open(
            global,
            ProjectScope::discover(&project, &project, true).unwrap(),
            Settings::default()
        )
        .err()
        .unwrap()
        .kind,
        SourceErrorKind::OutsideTrustedRoot
    );
}
#[test]
fn both_entrypoints_preserve_identical_argument_bytes() {
    use skills::commands::{Action, parse};
    let args = " --quoted='a b'\n尾部  ";
    assert_eq!(
        parse(&format!("/skill use alpha -- {args}")).unwrap(),
        Action::Use("alpha".into(), args.into())
    );
    assert_eq!(
        parse(&format!("/skill:alpha {args}")).unwrap(),
        Action::Use("alpha".into(), args.into())
    );
    assert_eq!(
        parse("/skill show alpha").unwrap(),
        Action::Show("alpha".into())
    );
    assert_eq!(parse("/skill list").unwrap(), Action::List);
    assert!(parse("/skill use alpha arg").is_err());
}

#[test]
fn skills_settings_are_owned_strict_and_resolve_against_their_source() {
    use magumu::sources::{ConfigSelection, UserDirectories, load_config};
    use serde_json::json;
    let definition = magumu::configuration::builtin_definition().unwrap();
    let mut document =
        serde_json::to_value(magumu::configuration::Config::demo()).unwrap();
    for settings in [
        json!({"paths":[""]}),
        json!({"paths":42}),
        json!({"paths":[],"trusted":true}),
        json!({"paths":null}),
    ] {
        document["skills"] = settings;
        assert!(definition.validate(&document).is_err());
    }
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.json");
    document["skills"] = json!({"paths":["extra-skills"]});
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let selection = ConfigSelection {
        explicit: Some(path),
        environment: None,
        directories: UserDirectories {
            config: temporary.path().join("config"),
            state: temporary.path().join("state"),
            cache: temporary.path().join("cache"),
        },
        project: temporary.path().into(),
        project_trusted: false,
    };
    let loaded = load_config(&selection).unwrap();
    assert_eq!(
        loaded.document["skills"]["paths"][0],
        temporary.path().join("extra-skills").to_str().unwrap()
    );
    // 显式配置所有者与来源解析文档保留相同路径。
    assert_eq!(
        serde_json::to_value(&loaded.config).unwrap()["skills"],
        loaded.document["skills"]
    );
    assert_eq!(
        loaded.config.skills.paths[0],
        temporary.path().join("extra-skills")
    );
    document["skills"] = json!({"paths":[""]});
    fs::write(
        selection.explicit.as_ref().unwrap(),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    assert_eq!(
        load_config(&selection).unwrap_err().kind,
        SourceErrorKind::InvalidConfig
    );
}

#[test]
fn project_configuration_extra_roots_follow_revocation() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let extra = temporary.path().join("extra");
    put(&extra.join("a/SKILL.md"), "extra", "desc", "extra body");
    let store = SkillCatalog::open_scoped(
        temporary.path().join("global"),
        ProjectScope::discover(&project, &project, true).unwrap(),
        Settings { paths: vec![extra] },
        true,
    )
    .unwrap();
    assert_eq!(store.snapshot().skills.len(), 1);
    store.revoke_project().unwrap();
    assert!(store.snapshot().skills.is_empty());
}

#[test]
fn discovery_does_not_decode_or_load_body() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let global = temporary.path().join("global");
    let path = global.join("skills/a/SKILL.md");
    put(&path, "alpha", "desc", "body");
    fs::write(&path, b"---\nname: alpha\ndescription: desc\n---\n\xff")
        .unwrap();
    let store = catalog(&global, &project, false);
    assert_eq!(store.snapshot().skills.len(), 1);
    assert_eq!(
        store.expand("alpha", 1, "").unwrap_err().kind,
        SourceErrorKind::InvalidEncoding
    );
}

#[test]
fn header_and_catalog_budgets_fail_atomically() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let global = temporary.path().join("global");
    let path = global.join("skills/a/SKILL.md");
    put(&path, "alpha", "desc", "body");
    let store = catalog(&global, &project, false);
    fs::write(
        &path,
        format!(
            "---\nname: alpha\ndescription: {}\n---\n",
            "x".repeat(16384)
        ),
    )
    .unwrap();
    assert_eq!(store.reload().unwrap_err().kind, SourceErrorKind::TooLarge);
    assert_eq!(store.snapshot().generation, 1);
    put(&path, "alpha", "desc", "body");
    for index in 0..255 {
        put(
            &global.join(format!("skills/entry-{index}/SKILL.md")),
            &format!("skill-{index}"),
            "desc",
            "body",
        );
    }
    let deduplicated = SkillCatalog::open(
        global.clone(),
        ProjectScope::discover(&project, &project, false).unwrap(),
        Settings {
            paths: vec![global.join("skills"); 32],
        },
    )
    .unwrap();
    assert_eq!(deduplicated.snapshot().skills.len(), 256);
    put(
        &global.join("skills/overflow/SKILL.md"),
        "overflow",
        "desc",
        "body",
    );
    assert_eq!(store.reload().unwrap_err().kind, SourceErrorKind::TooLarge);
    assert_eq!(store.snapshot().generation, 1);
}

#[cfg(unix)]
#[test]
fn fifo_and_broken_symlink_have_explicit_errors() {
    use std::os::unix::fs::symlink;
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let global = temporary.path().join("global");
    let path = global.join("skills/a/SKILL.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let scope = ProjectScope::discover(&project, &project, false).unwrap();
    assert_eq!(
        SkillCatalog::open(global.clone(), scope.clone(), Settings::default())
            .err()
            .unwrap()
            .kind,
        SourceErrorKind::NotRegularFile
    );
    fs::remove_file(&path).unwrap();
    symlink(global.join("missing"), &path).unwrap();
    assert_eq!(
        SkillCatalog::open(global, scope, Settings::default())
            .err()
            .unwrap()
            .kind,
        SourceErrorKind::BrokenSymlink
    );
}
