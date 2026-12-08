//! 实际宿主路径合同：仓库共享事实，独立state，不因配置位置变化迁移历史。
use magumu::{knowledge, sources::UserDirectories};
use magumu_context::ProjectIdentityExt;
use std::path::{Path, PathBuf};
fn directories(root: &Path) -> UserDirectories {
    UserDirectories {
        config: root.join("config"),
        state: root.join("state"),
        cache: root.join("cache"),
    }
}
fn databases(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root.join("state/knowledge"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "sqlite3")
        })
        .collect()
}
#[test]
fn memory_mode_does_not_create_state_and_non_vcs_projects_are_isolated() {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first");
    let second = temporary.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let mut dirs = directories(temporary.path());
    let memory = knowledge::open(&dirs, &first, true).unwrap();
    assert!(!dirs.state.exists());
    drop(memory);
    let original = knowledge::open(&dirs, &first, false).unwrap();
    assert_eq!(databases(temporary.path()).len(), 1);
    dirs.config = temporary.path().join("different-config");
    let changed = knowledge::open(&dirs, &first, false).unwrap();
    assert_eq!(databases(temporary.path()).len(), 1);
    let other = knowledge::open(&dirs, &second, false).unwrap();
    assert_eq!(databases(temporary.path()).len(), 2);
    assert!(!dirs.config.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dirs.state.join("knowledge"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    drop((original, changed, other));
}
#[test]
fn jj_repository_pointer_shares_one_state_database_without_sharing_workspace_paths()
 {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first");
    let second = temporary.path().join("second");
    std::fs::create_dir_all(first.join(".jj/repo")).unwrap();
    std::fs::create_dir_all(second.join(".jj")).unwrap();
    std::fs::write(
        second.join(".jj/repo"),
        first.join(".jj/repo").to_str().unwrap(),
    )
    .unwrap();
    let dirs = directories(temporary.path());
    let first_db = knowledge::open(&dirs, &first, false).unwrap();
    let second_db = knowledge::open(&dirs, &second, false).unwrap();
    assert_eq!(databases(temporary.path()).len(), 1);
    assert_ne!(
        magumu_run_controller::ProjectIdentity::workspace(&first),
        magumu_run_controller::ProjectIdentity::workspace(&second)
    );
    drop((first_db, second_db));
}

#[test]
fn real_git_linked_worktrees_resolve_one_common_repository_database() {
    let temporary = tempfile::tempdir().unwrap();
    let first = temporary.path().join("first");
    let second = temporary.path().join("linked");
    std::fs::create_dir(&first).unwrap();
    fn git(root: &Path, args: &[&str]) {
        let result = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    git(&first, &["init", "--quiet"]);
    git(
        &first,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
            "--quiet",
        ],
    );
    git(
        &first,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            second.to_str().unwrap(),
        ],
    );
    let dirs = directories(temporary.path());
    let first_db = knowledge::open(&dirs, &first, false).unwrap();
    let linked_db = knowledge::open(&dirs, &second, false).unwrap();
    assert_eq!(databases(temporary.path()).len(), 1);
    assert_ne!(
        magumu_run_controller::ProjectIdentity::workspace(&first),
        magumu_run_controller::ProjectIdentity::workspace(&second)
    );
    drop((first_db, linked_db));
}
