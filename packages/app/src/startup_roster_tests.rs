use super::*;
use std::time::Duration;

const ROLE: &str = "reviewer";
const MODEL: &str = "fixture/model";

fn start_held(application: &Application) -> (StartedSession, StartupHold) {
    start_for_initialization(
        application.clone(),
        AgentSettings::demo(),
        BTreeMap::from([(MODEL.into(), Rc::new(DemoModel) as Rc<dyn Model>)]),
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
        None,
    )
    .unwrap()
}

fn cli(workspace: &std::path::Path) -> Cli {
    let mut cli = Parser::new(std::env::args().skip(1), None).unwrap().cli;
    cli.workspace = workspace.to_owned();
    cli.requested_model = Some(MODEL.into());
    cli
}

async fn run_local(test: impl std::future::Future<Output = ()>) {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), test)
                .await
                .expect("startup roster actor and shutdown must respond");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn acp_stdio_and_retired_only_sessions_skip_builder_creation() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let mut cli = cli(root.path());
        let app = Application::new();
        let (StartedSession { runtime, client }, hold) = start_held(&app);
        cli.acp_stdio = true;
        assert_eq!(
            create_agents(&runtime, &cli, ROLE, root.path())
                .await
                .unwrap(),
            None
        );

        cli.acp_stdio = false;
        let builder = create_agents(&runtime, &cli, ROLE, root.path())
            .await
            .unwrap()
            .expect("an empty session gets a Builder");
        let roster = runtime.startup_roster().await.unwrap();
        assert_eq!(
            roster.agents,
            [StartupAgent {
                id: builder,
                model: MODEL.into(),
                has_backend: false
            }]
        );
        assert!(!roster.has_retired_agents);
        client
            .command(Command::DestroyAgent { agent: builder })
            .await
            .unwrap();

        let roster = runtime.startup_roster().await.unwrap();
        assert!(roster.agents.is_empty());
        assert!(roster.has_retired_agents);
        assert_eq!(
            create_agents(&runtime, &cli, ROLE, root.path())
                .await
                .unwrap(),
            None
        );
        hold.release().await.unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_external_launch_wins_over_first_live_id() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let mut cli = cli(root.path());
        let app = Application::new();
        let (StartedSession { runtime, client }, hold) = start_held(&app);
        let first = create_agents(&runtime, &cli, ROLE, root.path())
            .await
            .unwrap()
            .unwrap();
        magumu_run_controller::components::execution::install(
            &app,
            BTreeMap::new(),
        )
        .await
        .unwrap();
        cli.external_agent = Some("fixture".into());
        let external = create_agents(&runtime, &cli, ROLE, root.path())
            .await
            .unwrap()
            .unwrap();
        assert!(first < external);

        let roster = runtime.startup_roster().await.unwrap();
        assert_eq!(
            roster.agents,
            [
                StartupAgent {
                    id: first,
                    model: MODEL.into(),
                    has_backend: false
                },
                StartupAgent {
                    id: external,
                    model: String::new(),
                    has_backend: true
                },
            ]
        );
        recover_agent_models(&client, roster).await.unwrap();
        cli.external_agent = None;
        assert_eq!(
            create_agents(&runtime, &cli, ROLE, root.path())
                .await
                .unwrap(),
            Some(first)
        );
        hold.release().await.unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
    })
    .await;
}
