use magumu_agent::vcs::{Backend, Failure, Kind, RepositoryBackend, Workspace};
use magumu_vcs_provider::ProcessBackend;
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
async fn open(backend: &ProcessBackend, root: &Path) -> Rc<dyn RepositoryBackend> {
    backend.open(root.to_owned()).await.unwrap().unwrap()
}
fn token() -> CancellationToken {
    CancellationToken::new()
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
async fn cancelled_creation_existing_paths_and_foreign_retirement_have_no_side_effects() {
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
