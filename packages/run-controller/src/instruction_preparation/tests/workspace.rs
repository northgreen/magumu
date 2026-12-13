use super::*;
use magumu_session_api::{
    WorkspaceDiagnostic, WorkspaceFailure, WorkspaceOperation,
};

fn missing(path: &Path) -> WorkspaceDiagnostic {
    WorkspaceDiagnostic {
        path: path.display().to_string(),
        reason: WorkspaceFailure::Missing,
        operation: WorkspaceOperation::OpenWorkspace,
    }
}

#[tokio::test]
async fn workspace_failure_is_isolated_and_retry_preserves_disabled_intent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            idle(&mut engine);
            let mut snapshot = engine.snapshot.clone();
            snapshot.tasks.clear();
            snapshot.runs.clear();
            let path = root.path().join("removed");
            snapshot.agents.get_mut(&1).unwrap().workspace = path.clone();
            let mut healthy = snapshot.agents[&1].clone();
            healthy.id = 5;
            healthy.session = 6;
            healthy.workspace = root.path().into();
            snapshot.agents.insert(5, healthy);
            let mut history = snapshot.sessions[&4].clone();
            history.id = 6;
            snapshot.sessions.insert(6, history);
            let affected = snapshot.agents.get_mut(&1).unwrap();
            affected.enabled = false;
            snapshot
                .sessions
                .get_mut(&4)
                .unwrap()
                .messages
                .push(Message::text("user", "preserved history"));
            let journal_path = root.path().join("session.jsonl");
            let (mut journal, _) = Journal::open(&journal_path).unwrap();
            snapshot.sequence = 1;
            journal.append(&snapshot).unwrap();
            engine.client.application().shutdown().await.unwrap();

            let app = Application::new();
            app.start().await.unwrap();
            let source = Source::default();
            let diagnostic = missing(&path);
            let error = Error::WorkspaceUnavailable(diagnostic.clone());
            *source.failure.borrow_mut() = Some(error.clone());
            source.install(&app).await;
            let client = start_in_application(
                app.clone(),
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::default(),
                journal,
                snapshot,
            )
            .unwrap()
            .runtime;
            client.wait_ready().await.unwrap();
            let before = client.snapshot().await.unwrap();
            assert_eq!(
                before.workspace_failures,
                BTreeMap::from([(1, diagnostic.clone())])
            );
            assert!(source.frozen.borrow().contains_key(&6));
            assert_eq!(before.agents[&1].workspace, path);
            assert!(!before.agents[&1].enabled);
            assert_eq!(
                before.sessions[&4].messages[0].content,
                "preserved history"
            );
            assert_eq!(
                client
                    .command(Command::SendMessage {
                        agent: 1,
                        text: "blocked".into(),
                        blocks: vec![],
                    })
                    .await,
                Err(error.clone()),
            );
            *source.failure.borrow_mut() = Some(error.clone());
            let retry = Command::RetryAgentWorkspace { agent: 1 };
            assert_eq!(client.command(retry.clone()).await, Err(error));
            assert!(client.snapshot().await.unwrap().runs.is_empty());
            std::fs::create_dir(&path).unwrap();
            assert_eq!(client.command(retry.clone()).await, Ok(1));
            assert_eq!(client.command(retry).await, Ok(1));
            let after = Journal::read_latest(&journal_path).unwrap();
            assert!(after.workspace_failures.is_empty());
            assert_eq!(
                after.workspace_recoveries,
                BTreeMap::from([(1, diagnostic)])
            );
            assert!(!after.agents[&1].enabled);
            assert!(after.runs.is_empty());
            app.shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn new_workspace_validation_keeps_the_path_and_type() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, "test").unwrap();
    let absent = root.path().join("absent");
    assert_eq!(
        crate::workspace::agent_workspace_root(&absent),
        Err(Error::WorkspaceUnavailable(missing(&absent))),
    );
    assert_eq!(
        crate::workspace::agent_workspace_root(&file),
        Err(Error::WorkspaceUnavailable(WorkspaceDiagnostic {
            reason: WorkspaceFailure::NotDirectory,
            ..missing(&file)
        })),
    );
}
