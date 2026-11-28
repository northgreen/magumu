//! 子进程隔离环境变量；本地 HTTP 验证停用、回退和无鉴权路径。
use super::*;
const VARIABLE: &str = "MAGUMU_TEST_PROVIDER_CREDENTIAL_2026";
const SENTINEL: &str = "provider-secret-sentinel-2026";

#[test]
fn credential_environment_cases_are_process_isolated() {
    for (mode, value) in [
        ("missing", None),
        ("empty", Some("")),
        ("blank", Some(" \t\n")),
        ("ready", Some(SENTINEL)),
        ("all-disabled", None),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "availability::environment_case", "--ignored"]);
        command
            .env("MAGUMU_PROVIDER_CASE", mode)
            .env_remove(VARIABLE);
        if let Some(value) = value {
            command.env(VARIABLE, value);
        }
        let output = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(!text.contains(SENTINEL), "凭据泄漏");
        assert!(output.status.success(), "case {mode}: {text}");
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "由父测试以临时进程环境调用"]
async fn environment_case() {
    tokio::task::LocalSet::new().run_until(run_case()).await;
}

async fn run_case() {
    let mode = std::env::var("MAGUMU_PROVIDER_CASE").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
    let mut primary = provider(endpoint.clone());
    primary.api_key_env = Some(VARIABLE.into());
    let mut local = provider(endpoint);
    local.name = "zlocal".into();
    if mode == "all-disabled" {
        local.api_key_env = Some(VARIABLE.into());
    }
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    check_disabled_configuration_errors(&app, &primary).await;
    let models = components::providers::install(&app, &[primary.clone(), local.clone()])
        .await
        .unwrap();
    let entries = components::model_directory::snapshot(&app).await.unwrap();
    let aliases = entries
        .iter()
        .map(|entry| entry.alias.clone())
        .collect::<Vec<_>>();
    if mode == "all-disabled" {
        assert!(models.is_empty());
        assert!(aliases.is_empty());
        assert!(matches!(
            model_selection::select(None, Some("primary/fast"), &aliases),
            Err(Error::NoAvailableModel)
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
        check_all_disabled_task(&app, vec![primary, local]).await;
    } else {
        components::model_budget::install(&app, 4).await.unwrap();
        let expected = if mode == "ready" {
            "primary/fast"
        } else {
            "zlocal/fast"
        };
        assert_eq!(aliases[0], expected);
        assert_eq!(models.len(), if mode == "ready" { 4 } else { 2 });
        let choice = model_selection::select(None, Some("primary/fast"), &aliases).unwrap();
        assert_eq!(choice.resolved, expected);
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let input = request(&mut socket).await;
            assert_eq!(input["model"], "remote-fast");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                SSE.len(),
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(30), listener.accept())
                    .await
                    .is_err()
            );
        });
        let events = generate(models[expected].clone()).await.unwrap();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ModelEvent::Text(text) if text == "ok"))
        );
        server.await.unwrap();
    }
    drop(models);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn check_all_disabled_task(app: &Application, providers: Vec<ProviderConfig>) {
    let directory = tempfile::tempdir().unwrap();
    let mut config = Config::demo();
    config.providers = providers;
    config.default_model = Some("primary/fast".into());
    let client = start_in_application(
        app.clone(),
        config,
        Models::new(),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "no-model".into(),
            role: "reviewer".into(),
            model: String::new(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "no network".into(),
            acceptance: String::new(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    let revision = client.snapshot().await.unwrap().tasks[&task].revision;
    client
        .command(Command::Assign {
            task,
            agent,
            revision,
        })
        .await
        .unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.tasks[&task].state == TaskState::Failed {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        snapshot.tasks[&task].error,
        Some(Error::NoAvailableModel)
    ));
    assert!(snapshot.runs.is_empty());
    client.shutdown().await.unwrap();
}

async fn check_disabled_configuration_errors(app: &Application, provider: &ProviderConfig) {
    let mut bad = provider.clone();
    bad.adapter = "unknown-adapter".into();
    assert!(matches!(
        components::providers::install(app, &[bad]).await,
        Err(Error::Configuration(_))
    ));
    let mut bad = provider.clone();
    bad.options = serde_json::json!({"unknown_option": true});
    assert!(matches!(
        components::providers::install(app, &[bad]).await,
        Err(Error::Configuration(_))
    ));
    let mut bad = provider.clone();
    bad.models.push(bad.models[0].clone());
    assert!(matches!(
        components::providers::install(app, &[bad]).await,
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        components::providers::install(app, &[provider.clone(), provider.clone()]).await,
        Err(Error::Configuration(_))
    ));
    let mut bad = provider.clone();
    bad.endpoint = "not-a-url".into();
    assert!(matches!(
        components::providers::install(app, &[bad]).await,
        Err(Error::Configuration(_))
    ));
    assert!(
        components::model_directory::snapshot(app)
            .await
            .unwrap()
            .is_empty()
    );
}
