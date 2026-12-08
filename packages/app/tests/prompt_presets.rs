use magumu::sources::{
    ProjectScope,
    prompts::{Catalog, expand_template},
};
use std::{collections::BTreeMap, fs, path::Path};
fn put(path: &Path, name: &str, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("---\nname: {name}\ndescription: metadata only\nparameters:\n  - name: topic\n    description: subject\n  - name: style\n    default: concise\n---\n{body}")).unwrap();
}
#[test]
fn metadata_trust_conflicts_reload_and_literal_substitution() {
    let temporary = tempfile::tempdir().unwrap();
    let global = temporary.path().join("global");
    let project = temporary.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let path = global.join("presets/review.md");
    put(
        &path,
        "review",
        "PRIVATE {{topic}} {{style}} {{{{literal}}}} $(id)",
    );
    put(
        &project.join(".magumu/presets/duplicate.md"),
        "review",
        "SHADOW",
    );
    put(
        &project.join(".magumu/presets/local.md"),
        "local",
        "PROJECT {{topic}}",
    );
    let catalog = Catalog::open(
        global,
        ProjectScope::discover(&project, &project, true).unwrap(),
    )
    .unwrap();
    let snapshot = catalog.snapshot();
    assert_eq!(snapshot.prompts.len(), 2);
    assert_eq!(snapshot.conflicts.len(), 1);
    assert!(!format!("{snapshot:?}").contains("PRIVATE"));
    let body = catalog
        .expand_for(
            &project,
            "review",
            snapshot.generation,
            "'{{style}}' verbose",
        )
        .unwrap();
    assert_eq!(body, "PRIVATE {{style}} verbose {{literal}} $(id)");
    assert!(
        catalog
            .expand_for(&project, "review", snapshot.generation, "")
            .unwrap_err()
            .to_string()
            .contains("topic")
    );
    assert!(
        catalog
            .expand_for(&project, "review", snapshot.generation, "a b c")
            .is_err()
    );
    let other = temporary.path().join("other");
    fs::create_dir_all(other.join(".git")).unwrap();
    assert!(
        catalog
            .expand_for(&other, "local", snapshot.generation, "x")
            .is_err()
    );
    assert_eq!(catalog.snapshot_for(&other).unwrap().prompts.len(), 1);
    fs::write(&path, "---\nname: invalid\n---\n").unwrap();
    assert!(catalog.reload().is_err());
    assert_eq!(catalog.snapshot().generation, snapshot.generation);
    put(&path, "review", "changed {{topic}}");
    catalog.reload().unwrap();
    assert!(
        catalog
            .expand_for(&project, "review", snapshot.generation, "x")
            .is_err()
    );
    let generation = catalog.snapshot().generation;
    assert_eq!(
        catalog
            .expand_for(&project, "review", generation, "x")
            .unwrap(),
        "changed x"
    );
    catalog.revoke_project();
    assert_eq!(catalog.snapshot().prompts.len(), 1);
    assert!(
        catalog
            .expand_for(&project, "local", generation, "x")
            .is_err()
    );
}
#[test]
fn template_grammar_and_metadata_fail_explicitly() {
    let values = BTreeMap::from([("name", "中文\n{{unparsed}}".into())]);
    assert_eq!(
        expand_template("{{name}} {{{{escaped}}}}", &values).unwrap(),
        "中文\n{{unparsed}} {{escaped}}"
    );
    for invalid in ["{{missing}}", "{{name", "{{ name }}"] {
        assert!(expand_template(invalid, &values).is_err());
    }
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let path = temporary.path().join("global/presets/bad.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for header in [
        "name: a\nname: b\ndescription: duplicate",
        "name: a\ndescription: unknown\nshell: true",
        "name: a\ndescription: duplicate param\nparameters: [{name: x},{name: x}]",
        "name: a\ndescription: bad order\nparameters: [{name: x, default: a},{name: y}]",
    ] {
        fs::write(&path, format!("---\n{header}\n---\nbody")).unwrap();
        assert!(
            Catalog::open(
                temporary.path().join("global"),
                ProjectScope::discover(&project, &project, false).unwrap()
            )
            .is_err()
        );
    }
}

#[test]
fn role_prompt_files_are_not_discovered_as_slash_presets() {
    let temporary = tempfile::tempdir().unwrap();
    let global = temporary.path().join("global");
    let project = temporary.path().join("project");
    fs::create_dir_all(global.join("prompts")).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::write(
        global.join("prompts/implementer.md"),
        "角色正文，无预设元数据",
    )
    .unwrap();
    let path = global.join("presets/review.md");
    put(&path, "review", "{{topic}}");
    let catalog = Catalog::open(
        global,
        ProjectScope::discover(&project, &project, false).unwrap(),
    )
    .unwrap();
    let snapshot = catalog.snapshot();
    assert_eq!(snapshot.prompts.len(), 1);
    assert_eq!(snapshot.prompts[0].name, "review");
    assert_eq!(
        catalog
            .expand_for(&project, "review", snapshot.generation, "目标")
            .unwrap(),
        "目标"
    );
}
#[cfg(unix)]
#[test]
fn shared_skill_discovery_rejects_links_outside_trusted_root() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let global = temporary.path().join("global");
    let other = temporary.path().join("outside.md");
    put(&other, "escaped", "private");
    fs::create_dir_all(global.join("presets")).unwrap();
    std::os::unix::fs::symlink(&other, global.join("presets/link.md")).unwrap();
    assert!(
        Catalog::open(
            global,
            ProjectScope::discover(&project, &project, false).unwrap()
        )
        .is_err()
    );
}
