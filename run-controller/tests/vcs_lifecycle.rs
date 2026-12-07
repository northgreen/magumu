#![cfg(unix)]
use magumu_run_controller::{Application, Error, vcs};
use std::{
    os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration,
};
use tokio_util::sync::CancellationToken;
#[path = "fixtures/vcs_provider.rs"]
mod vcs_provider;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=VCS Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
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

#[tokio::test]
async fn live_creation_cancel_and_failed_acknowledgement_reap_process_and_workspace()
 {
    if let Ok(mode) = std::env::var("MAGUMU_VCS_CHILD_MODE") {
        tokio::task::LocalSet::new()
            .run_until(child_scenario(&mode))
            .await;
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let wrappers = temp.path().join("argv wrappers with spaces");
    std::fs::create_dir(&wrappers).unwrap();
    let original_path = std::env::var_os("PATH").unwrap();
    let real_git = std::env::split_paths(&original_path)
        .map(|path| path.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let wrapper = wrappers.join("git");
    std::fs::write(
        &wrapper,
        r#"#!/usr/bin/python3
import os, pathlib, subprocess, sys, time
args = sys.argv[1:]
if 'worktree' in args and 'add' in args:
    result = subprocess.run([os.environ['MAGUMU_VCS_REAL_GIT'], *args])
    if result.returncode:
        sys.exit(result.returncode)
    pathlib.Path(os.environ['MAGUMU_VCS_MARKER']).write_text(str(os.getpid()))
    if os.environ['MAGUMU_VCS_CHILD_MODE'] == 'fail':
        sys.exit(42)
    time.sleep(60)
else:
    os.execv(os.environ['MAGUMU_VCS_REAL_GIT'], ['git', *args])
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700))
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(wrappers).chain(std::env::split_paths(&original_path)),
    )
    .unwrap();
    for mode in ["cancel", "fail"] {
        let marker = temp.path().join(format!("{mode}-marker"));
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "live_creation_cancel_and_failed_acknowledgement_reap_process_and_workspace",
                "--nocapture",
            ])
            .env("PATH", &path)
            .env("MAGUMU_VCS_REAL_GIT", &real_git)
            .env("MAGUMU_VCS_MARKER", marker)
            .env("MAGUMU_VCS_CHILD_MODE", mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mode={mode}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn child_scenario(mode: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init"]);
    std::fs::write(root.join("file"), "baseline").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "baseline"]);
    let application = Application::new();
    application.start().await.unwrap();
    vcs_provider::install(&application).await;
    let client = vcs::Client::new(application.clone());
    let cancel = CancellationToken::new();
    let destination = temp.path().join("cancel child");
    let operation = client.create(&root, &destination, &cancel);
    tokio::pin!(operation);
    let marker = std::path::PathBuf::from(
        std::env::var_os("MAGUMU_VCS_MARKER").unwrap(),
    );
    let result = if mode == "cancel" {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                tokio::select! {
                    result = &mut operation => panic!("creation returned before cancellation: {result:?}"),
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {
                        if marker.exists() { break }
                    }
                }
            }
            assert!(destination.join("file").is_file());
            let status = application.status().await.unwrap();
            assert!(status.fibers.iter().any(|fiber| fiber.blockers.iter()
                .any(|blocker| matches!(blocker, composition_core::Blocker::InFlight { .. }))));
            cancel.cancel();
            operation.await
        }).await.unwrap()
    } else {
        tokio::time::timeout(Duration::from_secs(10), operation)
            .await
            .unwrap()
    };
    if mode == "cancel" {
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    } else {
        assert!(result.is_err(), "failed acknowledgement became success");
    }
    assert!(
        !destination.exists(),
        "partially created worktree survived cleanup"
    );
    assert!(client.list(&root).await.unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(root.join("file")).unwrap(),
        "baseline"
    );
    let pid: i32 = std::fs::read_to_string(marker).unwrap().parse().unwrap();
    // SAFETY: signal zero only queries the observed temporary wrapper PID.
    assert_eq!(unsafe { nix::libc::kill(pid, 0) }, -1);
    assert!(
        application
            .status()
            .await
            .unwrap()
            .fibers
            .iter()
            .all(|fiber| (!fiber.retired || fiber.pending_effects == 0)
                && fiber.failed_effect.is_none()
                && !fiber.blockers.iter().any(|blocker| matches!(
                    blocker,
                    composition_core::Blocker::InFlight { .. }
                )))
    );
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
