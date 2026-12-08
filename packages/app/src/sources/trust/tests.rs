//! 启动实体校验与装配失败时的持久批准保护。
use super::*;

#[test]
fn ordinary_writes_preserve_startup_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    let workspace = root.join("worktree");
    fs::create_dir_all(&workspace).unwrap();
    for name in [".git", ".jj"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let project =
        ProjectScope::discover(&workspace, &workspace, false).unwrap();
    let review =
        Review::inspect(&project, &temporary.path().join("state")).unwrap();
    fs::write(root.join("new.rs"), "fn main() {}\n").unwrap();
    fs::write(workspace.join("journal.jsonl"), "{}\n").unwrap();
    fs::create_dir(workspace.join("state")).unwrap();
    fs::write(root.join(".git/index"), "index update").unwrap();
    fs::write(root.join(".jj/op"), "operation update").unwrap();
    review.verify(&project).unwrap();
    fs::create_dir(root.join(".magumu")).unwrap();
    fs::write(root.join(".magumu/config.json"), "{}").unwrap();
    assert!(review.verify(&project).is_err());
}

#[test]
fn directory_replacement_invalidates_startup_snapshot() {
    for name in ["project", "worktree", ".git", ".jj"] {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let workspace = root.join("worktree");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir(root.join(".jj")).unwrap();
        let project =
            ProjectScope::discover(&workspace, &workspace, false).unwrap();
        let review =
            Review::inspect(&project, &temporary.path().join("state")).unwrap();
        let target = if name == "project" {
            root.clone()
        } else {
            root.join(name)
        };
        fs::rename(&target, temporary.path().join("retired")).unwrap();
        fs::create_dir(&target).unwrap();
        assert!(review.verify(&project).is_err(), "replaced {name}");
    }
}

#[test]
fn worktree_pointer_changes_invalidate_startup_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".git"), "gitdir: ../first\n").unwrap();
    let project = ProjectScope::discover(&root, &root, false).unwrap();
    let review =
        Review::inspect(&project, &temporary.path().join("state")).unwrap();
    fs::write(root.join(".git"), "gitdir: ../other\n").unwrap();
    assert!(review.verify(&project).is_err());
}

#[test]
fn failed_approval_preserves_previous_record() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    fs::create_dir_all(root.join(".magumu")).unwrap();
    let source = root.join(".magumu/config.json");
    fs::write(&source, "{}").unwrap();
    let project = ProjectScope::discover(&root, &root, false).unwrap();
    let state = temporary.path().join("state");
    Review::inspect(&project, &state)
        .unwrap()
        .remember(&project)
        .unwrap();
    let previous = Review::inspect(&project, &state).unwrap();
    let bytes = fs::read(&previous.path).unwrap();
    fs::write(&source, "{\"components\":[]}").unwrap();
    assert!(previous.remember(&project).is_err());
    assert_eq!(fs::read(&previous.path).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn symlink_replacement_of_scope_requires_fresh_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = ProjectScope::discover(&root, &root, false).unwrap();
    let state = temporary.path().join("state");
    let review = Review::inspect(&project, &state).unwrap();
    review.remember(&project).unwrap();
    let retired = temporary.path().join("retired");
    fs::rename(&root, &retired).unwrap();
    std::os::unix::fs::symlink(&retired, &root).unwrap();
    assert!(review.verify(&project).is_err());
    assert!(Review::inspect(&project, &state).is_err());
}
