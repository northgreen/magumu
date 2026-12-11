//! 子进程隔离环境变量；装配及目录查询始终保持惰性。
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
    ] {
        let mut command =
            std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "availability::environment_case", "--ignored"])
            .env("MAGUMU_PROVIDER_CASE", mode)
            .env_remove(VARIABLE);
        if let Some(value) = value {
            command.env(VARIABLE, value);
        }
        let output = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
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
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    check_configuration_errors(&app, &primary).await;
    let models = components::providers::install(&app, &[primary, local])
        .await
        .unwrap();
    let aliases = components::model_directory::snapshot(&app)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.alias)
        .collect::<Vec<_>>();
    assert_eq!(models.len(), 4);
    assert_eq!(aliases[0], "primary/fast");
    assert_eq!(
        model_selection::select(None, Some("primary/fast"), &aliases)
            .unwrap()
            .resolved,
        "primary/fast"
    );
    models["primary/fast"]
        .estimate(TokenInput::Text("query".into()))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    if mode != "ready" {
        let error = generate(models["primary/fast"].clone()).await.unwrap_err();
        assert_eq!(
            error,
            Error::Credential(if mode == "missing" {
                magumu_model::credentials::CredentialFailure::MissingEnvironment
            } else {
                magumu_model::credentials::CredentialFailure::InvalidValue
            })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
    }
    let server = tokio::task::spawn_local(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let input = request(&mut socket).await;
        assert_eq!(input["model"], "remote-fast");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
            SSE.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let expected = if mode == "ready" {
        "primary/fast"
    } else {
        "zlocal/fast"
    };
    let events = generate(models[expected].clone()).await.unwrap();
    assert!(
        events.iter().any(
            |event| matches!(event, ModelEvent::Text(text) if text == "ok")
        )
    );
    server.await.unwrap();
    drop(models);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
async fn check_configuration_errors(
    app: &Application,
    provider: &ProviderConfig,
) {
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
        components::providers::install(
            app,
            &[provider.clone(), provider.clone()]
        )
        .await,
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
