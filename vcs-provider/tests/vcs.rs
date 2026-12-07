use magumu_tools_provider::vcs::{Failure, Kind, Workspace};
use magumu_vcs_provider::{Backend, ProcessBackend, RepositoryBackend};
use std::{path::Path, process::Command, rc::Rc};
use tokio_util::sync::CancellationToken;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=VCS Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn jj(root: &Path, args: &[&str]) {
    let output = Command::new("jj")
        .args([
            "--no-pager",
            "--color=never",
            "--config",
            "user.name='VCS Test'",
            "--config",
            "user.email='test@example.invalid'",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
async fn open(
    backend: &ProcessBackend,
    root: &Path,
) -> Rc<dyn RepositoryBackend> {
    backend.open(root.to_owned()).await.unwrap().unwrap()
}
fn token() -> CancellationToken {
    CancellationToken::new()
}

/// A pathname replacement never inherits the original removal grant.
#[tokio::test]
async fn git_moved_workspace_replacement_is_not_managed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    git(&root, &["commit", "--allow-empty", "-m", "base"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    let workspace = repo.create(a.clone(), token()).await.unwrap();
    git(
        &root,
        &["worktree", "move", a.to_str().unwrap(), b.to_str().unwrap()],
    );
    git(&root, &["worktree", "add", "--detach", a.to_str().unwrap()]);
    assert_eq!(
        repo.retire(workspace, token()).await,
        Err(Failure::NotManaged)
    );
    assert!(a.join(".git").is_file());
    assert!(b.join(".git").is_file());
}

/// A shared-store name alone never proves directory ownership.
#[tokio::test]
async fn jj_moved_workspace_replacement_is_not_managed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    jj(&root, &["git", "init", "--no-colocate"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    let workspace = repo.create(a.clone(), token()).await.unwrap();
    std::fs::rename(&a, &b).unwrap();
    jj(
        &root,
        &[
            "workspace",
            "add",
            "--name",
            "replacement",
            a.to_str().unwrap(),
        ],
    );
    assert_eq!(
        repo.retire(workspace, token()).await,
        Err(Failure::NotManaged)
    );
    assert!(a.join(".jj").is_dir());
    assert!(b.join(".jj").is_dir());
}

/// Even an unchanged working-copy directory must match the registered name.
#[tokio::test]
async fn jj_name_rebound_to_other_directory_is_not_managed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    jj(&root, &["git", "init", "--no-colocate"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    let workspace = repo.create(a.clone(), token()).await.unwrap();
    jj(&a, &["workspace", "rename", "renamed"]);
    jj(
        &root,
        &[
            "workspace",
            "add",
            "--name",
            &workspace.name,
            b.to_str().unwrap(),
        ],
    );
    assert_eq!(
        repo.retire(workspace, token()).await,
        Err(Failure::NotManaged)
    );
    assert!(a.join(".jj").is_dir());
    assert!(b.join(".jj").is_dir());
}

/// A reserved but unfinished directory grants no rights over a replacement.
#[tokio::test]
async fn empty_directory_replacement_preserves_reserved_and_ready_paths() {
    for reserved in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init"]);
        git(&root, &["commit", "--allow-empty", "-m", "base"]);
        let backend = ProcessBackend::default();
        let repo = open(&backend, &root).await;
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let workspace = repo.create(a.clone(), token()).await.unwrap();
        if reserved {
            let ledger = root.join(".git/magumu-vcs-workspaces.json");
            let mut data: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&ledger).unwrap())
                    .unwrap();
            let directory = data[0]["state"]["Ready"]["directory"].clone();
            data[0]["state"] = serde_json::json!({"Reserved": directory});
            std::fs::write(ledger, serde_json::to_vec(&data).unwrap()).unwrap();
        }
        git(
            &root,
            &["worktree", "move", a.to_str().unwrap(), b.to_str().unwrap()],
        );
        std::fs::create_dir(&a).unwrap();
        assert_eq!(
            repo.retire(workspace.clone(), token()).await,
            Err(Failure::NotManaged)
        );
        assert!(a.is_dir());
        assert!(std::fs::read_dir(&a).unwrap().next().is_none());
        assert!(b.join(".git").is_file());
        assert_eq!(repo.list().await.unwrap(), vec![workspace]);
    }
}

#[tokio::test]
async fn legacy_or_malformed_ledger_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let ledger = root.join(".git/magumu-vcs-workspaces.json");
    for bytes in [
        br#"[{"name":"old","path":"/tmp/old"}]"#.as_slice(),
        br#"[{"name":"old","path":{"Unix":{"bytes":[0]}}}]"#.as_slice(),
    ] {
        std::fs::write(&ledger, bytes).unwrap();
        assert_eq!(repo.list().await, Err(Failure::InvalidOutput));
    }
}

#[tokio::test]
async fn git_admin_replacement_inside_same_directory_is_not_managed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    git(&root, &["commit", "--allow-empty", "-m", "base"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    let workspace = repo.create(a.clone(), token()).await.unwrap();
    git(&root, &["worktree", "add", "--detach", b.to_str().unwrap()]);
    std::fs::copy(b.join(".git"), a.join(".git")).unwrap();
    assert_eq!(
        repo.retire(workspace, token()).await,
        Err(Failure::NotManaged)
    );
    assert!(a.join(".git").is_file());
    assert!(b.join(".git").is_file());
}

/// An interrupted intent has no proven directory or admin identity.
#[tokio::test]
async fn unproven_intent_requires_cleanup_without_removing_empty_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    git(&root, &["commit", "--allow-empty", "-m", "base"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let destination = temp.path().join("target");
    let workspace = repo.create(destination.clone(), token()).await.unwrap();
    let ledger = root.join(".git/magumu-vcs-workspaces.json");
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    data[0]["state"] = serde_json::json!("Intent");
    std::fs::write(ledger, serde_json::to_vec(&data).unwrap()).unwrap();
    std::fs::remove_file(destination.join(".git")).unwrap();
    assert_eq!(
        repo.retire(workspace.clone(), token()).await,
        Err(Failure::CleanupRequired(workspace.path.clone()))
    );
    assert!(destination.is_dir());
    assert_eq!(repo.list().await.unwrap(), vec![workspace]);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_non_utf8_paths_survive_restart_and_retirement() {
    use std::os::unix::ffi::OsStringExt;
    for kind in [Kind::Git, Kind::Jujutsu] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        if kind == Kind::Git {
            git(&root, &["init"]);
            git(&root, &["commit", "--allow-empty", "-m", "base"]);
        } else {
            jj(&root, &["git", "init", "--no-colocate"]);
        }
        let backend = ProcessBackend::default();
        let repo = open(&backend, &root).await;
        let destination = temp
            .path()
            .join(std::ffi::OsString::from_vec(b"workspace-\xff".to_vec()));
        let workspace =
            repo.create(destination.clone(), token()).await.unwrap();
        drop(repo);
        drop(backend);
        let fresh = ProcessBackend::default();
        let reopened = open(&fresh, &root).await;
        assert_eq!(reopened.list().await.unwrap(), vec![workspace.clone()]);
        reopened.retire(workspace, token()).await.unwrap();
        assert!(!destination.exists());
    }
}

#[tokio::test]
async fn git_empty_detached_dirty_and_restart_retirement_preserve_user_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo space");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    git(&root, &["config", "user.name", "VCS Test"]);
    git(&root, &["config", "user.email", "test@example.invalid"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let empty = repo.status().await.unwrap();
    assert_eq!(empty.commit, None);
    assert!(!empty.dirty);
    let failed_path = temp.path().join("failed");
    assert!(repo.create(failed_path.clone(), token()).await.is_err());
    assert!(!failed_path.exists());
    std::fs::write(root.join("file"), "baseline").unwrap();
    let committed = repo.commit("baseline".into(), token()).await.unwrap();
    assert!(committed.commit.is_some());
    assert!(!committed.dirty);
    git(&root, &["checkout", "--detach"]);
    assert_eq!(repo.status().await.unwrap().commit, committed.commit);
    let destination = temp.path().join("linked tree space");
    let workspace = repo.create(destination.clone(), token()).await.unwrap();
    assert_eq!(
        repo.create(destination.clone(), token()).await,
        Err(Failure::DestinationExists)
    );
    assert_eq!(
        open(&backend, &destination)
            .await
            .status()
            .await
            .unwrap()
            .commit,
        committed.commit
    );
    std::fs::write(destination.join("file"), "dirty").unwrap();
    assert_eq!(
        repo.retire(workspace.clone(), token()).await,
        Err(Failure::Dirty)
    );
    assert_eq!(
        std::fs::read_to_string(destination.join("file")).unwrap(),
        "dirty"
    );
    git(&destination, &["restore", "file"]);
    std::fs::write(destination.join(".gitignore"), "private\n").unwrap();
    git(&destination, &["add", ".gitignore"]);
    git(&destination, &["commit", "-m", "ignore"]);
    std::fs::write(destination.join("private"), "user secret").unwrap();
    assert_eq!(
        repo.retire(workspace.clone(), token()).await,
        Err(Failure::Dirty)
    );
    assert_eq!(
        std::fs::read_to_string(destination.join("private")).unwrap(),
        "user secret"
    );
    std::fs::remove_file(destination.join("private")).unwrap();
    drop(repo);
    drop(backend);
    let fresh = ProcessBackend::default();
    let reopened = open(&fresh, &root).await;
    assert_eq!(reopened.list().await.unwrap(), vec![workspace.clone()]);
    reopened.retire(workspace, token()).await.unwrap();
    assert!(!destination.exists());
    assert!(reopened.list().await.unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("file")).unwrap(),
        "baseline"
    );
}

#[tokio::test]
async fn jj_colocation_change_identity_dirty_and_ignored_files_are_explicit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("colocated");
    std::fs::create_dir(&root).unwrap();
    jj(&root, &["git", "init", "--colocate"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let status = repo.status().await.unwrap();
    assert_eq!(status.kind, Kind::Jujutsu);
    assert!(status.change.is_some());
    assert!(!status.dirty);
    std::fs::write(root.join("file"), "JJ baseline").unwrap();
    assert!(repo.status().await.unwrap().dirty);
    // Configure identity in this temporary repo, never in the real user config.
    jj(&root, &["config", "set", "--repo", "user.name", "VCS Test"]);
    jj(
        &root,
        &[
            "config",
            "set",
            "--repo",
            "user.email",
            "test@example.invalid",
        ],
    );
    let status = repo.commit("JJ baseline".into(), token()).await.unwrap();
    assert!(!status.dirty);
    let destination = temp.path().join("JJ child space");
    let workspace = repo.create(destination.clone(), token()).await.unwrap();
    assert!(destination.join(".jj").is_dir());
    assert_eq!(
        open(&backend, &destination)
            .await
            .status()
            .await
            .unwrap()
            .kind,
        Kind::Jujutsu
    );
    std::fs::write(destination.join("file"), "JJ child dirty").unwrap();
    assert_eq!(
        repo.retire(workspace.clone(), token()).await,
        Err(Failure::Dirty)
    );
    jj(&destination, &["restore", "file"]);
    std::fs::write(destination.join(".gitignore"), "private\n").unwrap();
    jj(&destination, &["commit", "-m", "ignore"]);
    std::fs::write(destination.join("private"), "preserve").unwrap();
    assert_eq!(
        repo.retire(workspace.clone(), token()).await,
        Err(Failure::Dirty)
    );
    std::fs::remove_file(destination.join("private")).unwrap();
    drop(repo);
    let fresh = ProcessBackend::default();
    let reopened = open(&fresh, &root).await;
    assert_eq!(reopened.list().await.unwrap(), vec![workspace.clone()]);
    reopened.retire(workspace, token()).await.unwrap();
    assert!(!destination.exists());
}

#[tokio::test]
async fn cancelled_creation_existing_paths_and_foreign_retirement_have_no_side_effects()
 {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    std::fs::write(root.join("file"), "baseline").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "baseline"]);
    let backend = ProcessBackend::default();
    let repo = open(&backend, &root).await;
    let destination = temp.path().join("cancelled");
    let cancel = token();
    cancel.cancel();
    assert_eq!(
        repo.create(destination.clone(), cancel).await,
        Err(Failure::Cancelled)
    );
    assert!(!destination.exists());
    let existing = temp.path().join("user directory");
    std::fs::create_dir(&existing).unwrap();
    std::fs::write(existing.join("user file"), "preserve").unwrap();
    assert_eq!(
        repo.create(existing.clone(), token()).await,
        Err(Failure::DestinationExists)
    );
    let foreign = Workspace {
        name: "foreign".into(),
        path: existing.clone().into(),
    };
    assert_eq!(
        repo.retire(foreign, token()).await,
        Err(Failure::NotManaged)
    );
    assert_eq!(
        std::fs::read_to_string(existing.join("user file")).unwrap(),
        "preserve"
    );
    assert!(
        backend
            .open(temp.path().to_owned())
            .await
            .unwrap()
            .is_none()
    );
    assert!(backend.open(temp.path().join("missing")).await.is_err());
}
