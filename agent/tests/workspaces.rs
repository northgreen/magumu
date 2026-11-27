use magumu_agent::*;
use std::process::Command;
#[tokio::test]
async fn real_git_worktrees_are_isolated_without_resetting_original_changes() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-c")
            .arg("commit.gpgsign=false")
            .arg("-c")
            .arg("core.hooksPath=/dev/null")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    std::fs::write(repo.join("file"), "committed").unwrap();
    git(&["add", "file"]);
    git(&[
        "-c",
        "user.name=Runtime Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-m",
        "baseline",
    ]);
    std::fs::write(repo.join("file"), "uncommitted original").unwrap();
    let checkout = temp.path().join("checkout");
    create_worktree(&repo, &checkout).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join("file")).unwrap(),
        "uncommitted original"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("file")).unwrap(),
        "committed"
    );
    std::fs::write(checkout.join("file"), "agent work").unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join("file")).unwrap(),
        "uncommitted original"
    );
    assert!(create_worktree(&repo, &checkout).await.is_err());
}
#[tokio::test]
async fn real_jujutsu_workspace_creation_uses_jj_when_present() {
    if Command::new("jj").arg("--version").output().is_err() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let output = Command::new("jj")
        .args(["git", "init"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let checkout = temp.path().join("checkout");
    create_worktree(&repo, &checkout).await.unwrap();
    assert!(checkout.join(".jj").is_dir());
    assert!(repo.join(".jj").is_dir());
}
