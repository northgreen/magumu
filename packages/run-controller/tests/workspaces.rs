use futures_util::future::LocalBoxFuture;
use magumu_run_controller::{Application, Error, create_worktree, vcs};
use magumu_tools_provider::vcs::Result as VcsResult;
use magumu_vcs_provider::{Backend, ProcessBackend, RepositoryBackend};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
#[path = "fixtures/vcs_provider.rs"]
mod vcs_provider;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Runtime Test",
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
#[tokio::test]
async fn real_git_worktrees_are_isolated_without_resetting_original_changes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let repo = temp.path().join("repo with spaces");
            std::fs::create_dir(&repo).unwrap();
            git(&repo, &["init"]);
            std::fs::write(repo.join("file"), "committed").unwrap();
            git(&repo, &["add", "file"]);
            git(&repo, &["commit", "-m", "baseline"]);
            std::fs::write(repo.join("file"), "uncommitted original").unwrap();
            let checkout = temp.path().join("checkout with spaces");
            let app = Application::new();
            app.start().await.unwrap();
            vcs_provider::install(&app).await;
            create_worktree(&app, &repo, &checkout).await.unwrap();
            assert_eq!(
                std::fs::read_to_string(repo.join("file")).unwrap(),
                "uncommitted original"
            );
            assert_eq!(
                std::fs::read_to_string(checkout.join("file")).unwrap(),
                "committed"
            );
            let status = vcs::Client::new(app.clone())
                .status(&checkout)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(status.kind, magumu_tools_provider::vcs::Kind::Git);
            assert!(!status.dirty);
            std::fs::write(checkout.join("file"), "agent work").unwrap();
            assert_eq!(
                std::fs::read_to_string(repo.join("file")).unwrap(),
                "uncommitted original"
            );
            assert!(create_worktree(&app, &repo, &checkout).await.is_err());
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn real_jujutsu_workspace_creation_uses_jj_when_present() {
    tokio::task::LocalSet::new()
        .run_until(async {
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
            let app = Application::new();
            app.start().await.unwrap();
            vcs_provider::install(&app).await;
            create_worktree(&app, &repo, &checkout).await.unwrap();
            assert!(checkout.join(".jj").is_dir());
            let status = vcs::Client::new(app.clone())
                .status(&checkout)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(status.kind, magumu_tools_provider::vcs::Kind::Jujutsu);
            assert!(status.change.is_some());
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn coordinator_workspace_command_uses_the_same_directory_and_ownership_ledger()
 {
    use magumu_run_controller::{
        AgentSettings, Command as AgentCommand, Journal, Snapshot, Tools,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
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
            let client = magumu_run_controller::start_in_application(
                application.clone(),
                AgentSettings::demo(),
                std::collections::BTreeMap::new(),
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let destination = temp.path().join("managed child");
            client
                .command(AgentCommand::CreateWorkspace {
                    root: root.clone(),
                    destination: destination.clone(),
                })
                .await
                .unwrap();
            let vcs = vcs::Client::new(application.clone());
            let managed = vcs.list(&root).await.unwrap();
            assert_eq!(managed.len(), 1);
            assert_eq!(managed[0].path, destination.clone().into());
            vcs.retire(
                &root,
                managed[0].clone(),
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
            assert!(!destination.exists());
            assert!(vcs.list(&root).await.unwrap().is_empty());
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}

#[derive(Default)]
struct GatedRepositoryLookup {
    backend: ProcessBackend,
    opens: Cell<usize>,
    started: Notify,
    release: Notify,
}

impl Backend for GatedRepositoryLookup {
    fn open(
        &self,
        path: PathBuf,
    ) -> LocalBoxFuture<'_, VcsResult<Option<Rc<dyn RepositoryBackend>>>> {
        Box::pin(async move {
            let count = self.opens.get() + 1;
            self.opens.set(count);
            if count == 1 {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.backend.open(path).await
        })
    }
}

#[tokio::test]
async fn workspace_candidate_keeps_cancellation_and_destination_checks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let repo = temp.path().join("repo");
            std::fs::create_dir(&repo).unwrap();
            git(&repo, &["init"]);
            let destination = temp.path().join("workspace");
            let app = Application::new();
            app.start().await.unwrap();
            let backend = Rc::new(GatedRepositoryLookup::default());
            magumu_vcs_provider::install_backend(&app, backend.clone())
                .await
                .unwrap();
            let client = vcs::Client::new(app.clone());
            let cancel = CancellationToken::new();
            let deny_write = async {
                backend.started.notified().await;
                cancel.cancel();
                backend.release.notify_one();
            };
            let (result, ()) =
                tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(
                        client.create(&repo, &destination, &cancel),
                        deny_write
                    )
                })
                .await
                .unwrap();
            assert!(matches!(result, Err(Error::Cancelled)));
            assert_eq!(backend.opens.get(), 1, "writable directory was opened");
            assert!(!destination.exists());

            std::fs::write(&destination, "existing file").unwrap();
            let result = client
                .create(&repo, &destination, &CancellationToken::new())
                .await;
            assert!(matches!(result, Err(Error::Io(message))
                if message == "VCS：DestinationExists"));
            assert_eq!(
                backend.opens.get(),
                3,
                "writer did not re-open the repository"
            );
            assert_eq!(
                std::fs::read_to_string(destination).unwrap(),
                "existing file"
            );
            assert!(client.list(&repo).await.unwrap().is_empty());
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
