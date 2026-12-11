//! 真实 HTTP、Worker 与请求记录覆盖故障转移及普通推理设置。
use super::*;
use magumu_run_controller::{model_selection::failover, thinking::Thinking};
use std::cell::RefCell;

fn definitions(endpoint: &str) -> Vec<ProviderConfig> {
    let mut primary = provider(endpoint.into());
    primary.retry.failover = vec!["backup".into()];
    primary.retry.transport_errors = true;
    primary.retry.max_attempts = Some(2);
    primary.timeouts.response_headers_ms = Some(40);
    for model in &mut primary.models {
        model.thinking_levels = Some(vec![Thinking::Low, Thinking::High]);
    }
    let mut backup = primary.clone();
    backup.name = "backup".into();
    backup.retry.failover.clear();
    backup.models.remove(0);
    vec![primary, backup]
}

#[test]
fn graph_rejects_cycles_unknowns_duplicates_and_excess_depth() {
    let mut providers = definitions("http://127.0.0.1:9/test");
    failover::validate(&providers).unwrap();
    assert_eq!(
        failover::targets(&providers, "primary/fast").unwrap(),
        ["backup/large"]
    );
    let additional = providers[0].models[0].clone();
    providers[1].models.push(additional);
    assert_eq!(
        failover::targets(&providers, "primary/fast").unwrap(),
        ["backup/large", "backup/fast"],
    );
    providers[1].retry.failover = vec!["primary/fast".into()];
    assert!(failover::validate(&providers).is_err());
    providers[1].retry.failover.clear();
    providers[0].retry.failover = vec!["missing/model".into()];
    assert!(failover::validate(&providers).is_err());
    providers[0].retry.failover = vec!["backup".into(), "backup/large".into()];
    assert!(failover::validate(&providers).is_err());
    let mut chain = Vec::new();
    for index in 0..10 {
        let mut item = providers[1].clone();
        item.name = format!("p{index}");
        if index < 9 {
            item.retry.failover = vec![format!("p{}", index + 1)];
        }
        chain.push(item);
    }
    assert!(failover::validate(&chain).is_err());
}

#[tokio::test]
async fn lazy_failover_target_checks_credentials_at_send_time() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(5), lazy_target())
                .await
                .unwrap();
        })
        .await;
}

async fn lazy_target() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        format!("http://{}/generate", listener.local_addr().unwrap());
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let mut providers = definitions(&endpoint);
    providers[1].api_key_env = Some(format!(
        "MAGUMU_ABSENT_FAILOVER_CREDENTIAL_{}",
        std::process::id(),
    ));
    assert!(std::env::var(providers[1].api_key_env.as_ref().unwrap()).is_err());
    let mut invalid = providers.clone();
    invalid[1].options = serde_json::json!({"unknown_option": true});
    let result = components::providers::install(&app, &invalid).await;
    assert!(matches!(result, Err(Error::Configuration(_))));
    assert!(
        app.provider(&components::model::interface("primary/fast"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        components::model_directory::snapshot(&app)
            .await
            .unwrap()
            .is_empty()
    );
    let models = components::providers::install(&app, &providers)
        .await
        .unwrap();
    assert!(
        app.provider(&components::model::interface("backup/large"))
            .await
            .unwrap()
            .is_some()
    );
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let error = generate(models["backup/large"].clone()).await.unwrap_err();
    assert_eq!(
        error,
        Error::Credential(
            magumu_model::credentials::CredentialFailure::MissingEnvironment
        )
    );
    assert!(!failover::eligible(&error));
    assert!(
        tokio::time::timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let body = request(&mut socket).await;
        assert_eq!(body["model"], "remote-fast");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
            SSE.len(),
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    };
    let (events, ()) =
        tokio::join!(generate(models["primary/fast"].clone()), server);
    assert!(
        events.unwrap().iter().any(
            |event| matches!(event, ModelEvent::Text(text) if text == "ok")
        )
    );
    drop(models);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[test]
fn strict_configuration_resolves_thinking_metadata_and_rejects_unknown_levels()
{
    let mut config = AgentSettings::demo();
    config.providers = definitions("http://127.0.0.1:9/test");
    config.thinking = Some(Thinking::Low);
    let document = serde_json::to_value(&config).unwrap();
    let parsed = AgentSettings::parse(&document.to_string()).unwrap();
    assert_eq!(parsed.thinking, Some(Thinking::Low));
    assert_eq!(
        parsed.providers[0].models[0].thinking_levels,
        Some(vec![Thinking::Low, Thinking::High])
    );
    assert_eq!(
        parsed.model_metadata["primary/fast"]
            .metadata
            .thinking_levels,
        Some(vec![
            magumu_model::settings::ThinkingMetadata::Low,
            magumu_model::settings::ThinkingMetadata::High
        ])
    );
    for invalid in [serde_json::json!("none"), serde_json::json!(12)] {
        let mut bad = document.clone();
        bad["thinking"] = invalid;
        assert!(AgentSettings::parse(&bad.to_string()).is_err());
    }
    let mut bad = document;
    bad["providers"][0]["retry"]["failover"] = serde_json::json!(["absent"]);
    assert!(AgentSettings::parse(&bad.to_string()).is_err());
}

#[tokio::test]
async fn timeout_exhaustion_transfers_actual_model_budget_and_freezes_thinking()
{
    tokio::task::LocalSet::new().run_until(run_transfer()).await;
}

async fn run_transfer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/test", listener.local_addr().unwrap());
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    let server = tokio::task::spawn_local(serve_transfer(listener, first_tx));
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let providers = definitions(&endpoint);
    let models = components::providers::install(&app, &providers)
        .await
        .unwrap();
    let observed = Rc::new(RefCell::new(Vec::new()));
    provide_context_probe(&app, observed.clone()).await;
    let mut config = AgentSettings::demo();
    config.providers = providers;
    config.thinking = Some(Thinking::Low);
    for role in &mut config.roles {
        role.tools.clear();
    }
    let client = start_in_application(
        app.clone(),
        config,
        models,
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "transfer".into(),
            role: "reviewer".into(),
            model: "primary/fast".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "local transfer".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    first_rx.await.unwrap();
    // 在途默认更新只作用于下一逻辑请求；同一次转移链保持原冻结等级。
    client
        .command(Command::SetThinking {
            agent: None,
            thinking: Some(Thinking::High),
        })
        .await
        .unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.turns[&turn].execution.state == TaskState::Completed {
                break snapshot;
            }
            assert_ne!(
                snapshot.turns[&turn].execution.state,
                TaskState::Failed,
                "{:?}",
                snapshot.runs
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    server.await.unwrap();
    let run = snapshot.runs.values().next().unwrap();
    assert_eq!(run.requests.len(), 2);
    assert_eq!(run.requests[0].model, "primary/fast");
    assert!(failover::eligible(
        run.requests[0].failure.as_ref().unwrap()
    ));
    assert_eq!(run.requests[1].model, "backup/large");
    assert_eq!(run.requests[1].parent_request, Some(0));
    assert_eq!(run.requests[1].thinking, Some(Thinking::Low));
    assert_eq!(snapshot.agents[&agent].model, "primary/fast");
    assert_eq!(&*observed.borrow(), &[(16000, 2048), (64000, 4096)]);
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}

async fn serve_transfer(
    listener: TcpListener,
    first: tokio::sync::oneshot::Sender<()>,
) {
    let mut first = Some(first);
    let mut stalled = Vec::new();
    for index in 0..3 {
        let (mut socket, _) = listener.accept().await.unwrap();
        let body = request(&mut socket).await;
        assert_eq!(body["reasoning_effort"], "low");
        if index < 2 {
            assert_eq!(body["model"], "remote-fast");
            assert_eq!(body["max_tokens"], 1024);
            stalled.push(socket);
            if let Some(first) = first.take() {
                first.send(()).unwrap();
            }
        } else {
            assert_eq!(body["model"], "remote-large");
            assert_eq!(body["max_tokens"], 2048);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                SSE.len(),
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    }
}

#[tokio::test]
async fn mixed_failures_and_first_consumer_event_freeze_transfer() {
    tokio::task::LocalSet::new()
        .run_until(run_boundaries())
        .await;
}

async fn run_boundaries() {
    for published in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint =
            format!("http://{}/test", listener.local_addr().unwrap());
        let server =
            tokio::task::spawn_local(serve_boundary(listener, published));
        let app = Application::new();
        app.start().await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        let mut providers = definitions(&endpoint);
        providers[0].timeouts.read_idle_ms = Some(40);
        let models = components::providers::install(&app, &providers)
            .await
            .unwrap();
        let error = generate(models["primary/fast"].clone()).await.unwrap_err();
        assert!(!failover::eligible(&error));
        if published {
            assert!(matches!(
                error,
                Error::ModelTimeout {
                    phase: ModelTimeoutPhase::ResponseBody,
                    ..
                }
            ));
        } else {
            assert!(
                matches!(&error, Error::ProviderExhausted { failures, .. }
                if failures.len() == 2 && failures[0].status == Some(503)
                    && failures[1].kind == "ModelTimeout"),
                "{error:?}"
            );
        }
        server.await.unwrap();
        app.shutdown().await.unwrap();
    }
}

async fn serve_boundary(listener: TcpListener, published: bool) {
    let (mut first, _) = listener.accept().await.unwrap();
    request(&mut first).await;
    if published {
        first
            .write_all(
                concat!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n",
                    "Connection: close\r\n\r\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"prefix\"}}]}\n\n",
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    } else {
        first
            .write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .await
            .unwrap();
        drop(first);
        let (mut second, _) = listener.accept().await.unwrap();
        request(&mut second).await;
        first = second;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err()
    );
    drop(first);
}

#[tokio::test]
async fn unsupported_thinking_and_declared_tool_rejection_send_no_http() {
    tokio::task::LocalSet::new()
        .run_until(run_unsupported())
        .await;
}

async fn run_unsupported() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/test", listener.local_addr().unwrap());
    let app = Application::new();
    app.start().await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let mut providers = definitions(&endpoint);
    providers[0].models[0].tools = Some(false);
    let models = components::providers::install(&app, &providers)
        .await
        .unwrap();
    for tools in [false, true] {
        let (tx, _rx) = tokio::sync::mpsc::channel(32);
        let request = ModelRequest {
            audit: None,
            cache_key: None,
            messages: vec![Message::text("user", "test")],
            output_limit: Some(1024),
            thinking: (!tools).then_some(Thinking::Medium),
            tools: if tools {
                vec![ToolSpec {
                    name: "probe".into(),
                    description: "probe".into(),
                    input: serde_json::json!({}),
                    output: serde_json::json!({}),
                    generation: 1,
                    permission: Permission::Read,
                    parallel: false,
                    default_policy: None,
                }]
            } else {
                vec![]
            },
        };
        let error = models["primary/fast"]
            .generate(request, tx, CancellationToken::new())
            .await
            .unwrap_err();
        if tools {
            assert!(matches!(error, Error::InvalidArguments(_)));
        } else {
            assert!(
                matches!(error, Error::ThinkingUnsupported { .. }),
                "{error:?}"
            );
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    app.shutdown().await.unwrap();
}
