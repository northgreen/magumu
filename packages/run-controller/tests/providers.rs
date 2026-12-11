use composition_compat::{ComponentValue, ExportObject};

use magumu_run_controller::*;
use std::{cell::Cell, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
#[path = "providers/availability.rs"]
mod availability;
#[path = "providers/backoff_rules.rs"]
mod backoff_rules;
#[path = "providers/model_controls.rs"]
mod model_controls;
#[path = "providers/rules.rs"]
mod rules;
#[path = "providers/tool_boundary.rs"]
mod tool_boundary;
#[path = "providers/unlimited.rs"]
mod unlimited;
fn provider(endpoint: String) -> ProviderConfig {
    serde_json::from_value(serde_json::json!({
        "name": "primary",
        "adapter": "openai-chat-completions",
        "endpoint": endpoint,
        "max_concurrent": 1,
        "retry": {
            "max_attempts": 3,
            "initial_delay_ms": 10,
            "max_delay_ms": 20,
        },
        "models": [
            {
                "name": "fast",
                "model": "remote-fast",
                "context_length": 16000,
                "max_output_tokens": 2048,
                "output_limit": 1024,
                "parameters": { "temperature": 0.3 },
            },
            {
                "name": "large",
                "model": "remote-large",
                "context_length": 64000,
                "max_output_tokens": 4096,
                "output_limit": 2048,
            },
        ],
    }))
    .unwrap()
}
#[test]
fn generated_interface_identities_respect_shared_directory_limits() {
    let mut config = provider("http://localhost/test".into());
    config.models[0].name = "m".repeat(128);
    assert!(config.validate().is_err());
    config.models[0].name = "fast".into();
    config.adapter = "a".repeat(128);
    assert!(config.validate().is_err());
}

#[test]
fn default_adapter_major_matches_the_installed_factory_contract() {
    use components::adapter::{ADAPTER_PROTOCOL_MAJOR, AdapterFactory, OPENAI};
    // 磁盘配置保留待解析标记，运行时从实际发布的服务选择major。
    let config = provider("http://localhost/test".into());
    assert_eq!(config.adapter_version, 0);
    let contract =
        components::adapter::contract(OPENAI, ADAPTER_PROTOCOL_MAJOR);
    assert_eq!(
        contract.interface.major,
        AdapterFactory::contract().interface.major
    );
    assert_eq!(
        contract.methods,
        AdapterFactory::contract().methods,
        "默认 major 必须指向同一 describe/open 协议"
    );
}
async fn provide_context_probe(
    app: &Application,
    records: Rc<std::cell::RefCell<Vec<(usize, usize)>>>,
) {
    app.provide(components::context::contract(), move |owner, executor| {
        let records = records.clone();
        Box::pin(async move {
            composition_compat::Object::export(
                &executor,
                owner,
                components::context::contract(),
                move |_, method, args| {
                    let records = records.clone();
                    Box::pin(
                        async move { context_probe(&records, &method, args) },
                    )
                },
            )
        })
    })
    .await
    .unwrap();
}
fn context_probe(
    records: &std::cell::RefCell<Vec<(usize, usize)>>,
    method: &str,
    mut args: Vec<composition_compat::Value>,
) -> composition_compat::Result<composition_compat::Effect> {
    let output = if method == "project" {
        let input =
            components::context::Projection::from_value(args.remove(0))?;
        records
            .borrow_mut()
            .push((input.builder.limit, input.builder.output_reserve));
        input
            .builder
            .build_instructions(
                &input.session,
                &input.system,
                &input.live,
                &input.tools,
                &DemoModel,
            )
            .map(|(messages, tokens)| components::context::Projected {
                materialization: None,
                messages,
                tokens,
                instructions: None,
            })
            .into_value()?
    } else {
        components::context::Compression::from_value(args.remove(0))?;
        Ok::<Option<Summary>, Error>(None).into_value()?
    };
    Ok(composition_compat::Effect::read(output))
}
#[tokio::test]
async fn changing_models_updates_actual_context_projection_and_request_output_limit()
 {
    tokio::task::LocalSet::new()
        .run_until(run_budget_projection())
        .await;
}
async fn run_budget_projection() {
    // 准备：本地HTTP校验两个模型的实际输出上限；组件探针记录构建预算。
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(async move {
        for (remote, limit) in [("remote-fast", 1024), ("remote-large", 2048)] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = request(&mut socket).await;
            assert_eq!(body["model"], remote);
            assert_eq!(body["max_tokens"], limit);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                SSE.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let definition = provider(format!("http://{address}/test"));
    let models =
        components::providers::install(&app, std::slice::from_ref(&definition))
            .await
            .unwrap();
    let observed = Rc::new(std::cell::RefCell::new(vec![]));
    provide_context_probe(&app, observed.clone()).await;
    let mut config = AgentSettings::demo();
    config.providers = vec![definition];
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
    client.snapshot().await.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "budgets".into(),
            role: "reviewer".into(),
            model: "primary/fast".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    // 触发：切换模型并执行，不能只断言配置而不观察真实请求。
    for model in ["primary/fast", "primary/large"] {
        client
            .command(Command::ChangeModel {
                agent,
                model: model.into(),
            })
            .await
            .unwrap();
        let turn = client
            .command(Command::SendMessage {
                agent,
                text: "verify per-model budget".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                if snapshot.turns[&turn].execution.state == TaskState::Completed
                {
                    break;
                }
                assert_ne!(
                    snapshot.turns[&turn].execution.state,
                    TaskState::Failed,
                    "{:?}",
                    snapshot.runs
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    // 断言与回收：两个请求均完成，预算必须随模型切换且所有资源退出。
    server.await.unwrap();
    assert_eq!(&*observed.borrow(), &[(16000, 2048), (64000, 4096)]);
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
}
async fn request(socket: &mut tokio::net::TcpStream) -> serde_json::Value {
    let mut bytes = vec![];
    let mut block = [0; 8192];
    loop {
        let n = socket.read(&mut block).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&block[..n]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            let length = String::from_utf8_lossy(&bytes[..end])
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap();
            if bytes.len() >= end + 4 + length {
                return serde_json::from_slice(
                    &bytes[end + 4..end + 4 + length],
                )
                .unwrap();
            }
        }
    }
}
async fn generate(model: Rc<dyn Model>) -> Result<Vec<ModelEvent>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let result = model
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![Message::text("user", "test")],
                tools: vec![],
                output_limit: Some(1024),
            },
            tx,
            CancellationToken::new(),
        )
        .await;
    result?;
    let mut events = vec![];
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    Ok(events)
}
const SSE: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

/// 计数以服务端实际收到请求为准；最后一次失败后仍监听以发现越界重试。
async fn failing_server(
    listener: TcpListener,
    expected: u32,
    response: &'static [u8],
) -> u32 {
    let mut received = 0;
    for _ in 0..expected {
        let (mut socket, _) =
            tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap();
        request(&mut socket).await;
        received += 1;
        socket.write_all(response).await.unwrap();
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err(),
        "重试次数越界"
    );
    received
}

#[tokio::test]
async fn max_attempts_counts_the_first_request_and_returns_the_last_http_error()
{
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for attempts in [1, 3] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::task::spawn_local(failing_server(
                listener,
                attempts,
                b"HTTP/1.1 503 Busy\r\nRetry-After: 0\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            ));
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            components::model_budget::install(&app, Some(4))
                .await
                .unwrap();
            let mut config = provider(format!("http://{address}/test"));
            config.retry.max_attempts = Some(u64::from(attempts));
            let models = components::providers::install(&app, &[config])
                .await
                .unwrap();

            let result = generate(models["primary/fast"].clone()).await;
            assert!(matches!(
                result,
                Err(Error::ModelHttp { status: 503, .. })
            ));
            assert_eq!(server.await.unwrap(), attempts);

            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    }
}

#[tokio::test]
async fn transport_errors_retry_only_when_enabled_and_before_any_event() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for enabled in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let attempts = if enabled { 3 } else { 1 };
            // 声明未完成的响应体后断开，且不发送任何 SSE 事件。
            let server = tokio::task::spawn_local(failing_server(
                listener,
                attempts,
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 99\r\nConnection: close\r\n\r\n",
            ));
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            components::model_budget::install(&app, Some(4))
                .await
                .unwrap();
            let mut config = provider(format!("http://{address}/test"));
            config.retry.transport_errors = enabled;
            let models = components::providers::install(&app, &[config])
                .await
                .unwrap();

            assert!(matches!(
                generate(models["primary/fast"].clone()).await,
                Err(Error::ModelTransport { .. })
            ));
            assert_eq!(server.await.unwrap(), attempts);

            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    }
}
#[tokio::test]
async fn different_models_share_one_provider_concurrency_slot() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let active = Rc::new(Cell::new(0));
        let peak = Rc::new(Cell::new(0));
        let maximum = peak.clone();
        let server = tokio::task::spawn_local(async move {
            let mut workers = vec![];
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let active = active.clone();
                let peak = maximum.clone();
                workers.push(tokio::task::spawn_local(async move {
                    let body = request(&mut socket).await;
                    let remote = body["model"].as_str().unwrap();
                    assert!(["remote-fast", "remote-large"].contains(&remote));
                    active.set(active.get() + 1);
                    peak.set(peak.get().max(active.get()));
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{SSE}",
                        SSE.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                    active.set(active.get() - 1);
                }));
            }
            for worker in workers {
                worker.await.unwrap();
            }
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let models = components::providers::install(
            &app,
            &[provider(format!("http://{address}/test"))],
        )
        .await
        .unwrap();
        let (first, second) = tokio::join!(
            generate(models["primary/fast"].clone()),
            generate(models["primary/large"].clone())
        );
        first.unwrap();
        second.unwrap();
        server.await.unwrap();
        assert_eq!(peak.get(), 1);
        app.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn provider_retries_only_before_events_and_binds_remote_model_parameters()
{
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_local(async move {
            for attempt in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = request(&mut socket).await;
                assert_eq!(body["model"], "remote-fast");
                assert_eq!(body["temperature"], 0.3);
                assert_eq!(body["max_tokens"], 1024);
                let response = if attempt < 2 {
                    format!(
                        "HTTP/1.1 {} Busy\r\nRetry-After: 0\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
                        if attempt == 0 { 429 } else { 503 }
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                        SSE.len()
                    )
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let models = components::providers::install(
            &app,
            &[provider(format!("http://{address}/test"))],
        )
        .await
        .unwrap();
        assert_eq!(models.len(), 2);
        let events = generate(models["primary/fast"].clone()).await.unwrap();
        assert!(
            events.iter().any(
                |event| matches!(event,ModelEvent::Text(text)if text=="ok")
            )
        );
        server.await.unwrap();
        let audit =
            magumu_run_controller::network_audit::Client::new(app.clone())
                .page(0, 100)
                .await
                .unwrap();
        assert_eq!(audit.records.len(), 3);
        let logical = audit.records[0].start.correlation.request;
        assert!(logical.is_some());
        for (index, record) in audit.records.iter().enumerate() {
            assert_eq!(record.start.correlation.request, logical);
            assert_eq!(record.start.correlation.attempt, index as u32 + 1);
            if index < 2 {
                assert!(record.retry.as_ref().unwrap().scheduled);
                assert!(!record.retry.as_ref().unwrap().published);
            }
        }
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }
}
#[tokio::test]
async fn published_output_prevents_replaying_a_broken_stream() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let count = Rc::new(Cell::new(0));
        let calls = count.clone();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            calls.set(calls.get() + 1);
            request(&mut socket).await;
            socket
                .write_all(
                    concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: text/event-stream\r\n",
                        "Content-Length: 9999\r\nConnection: close\r\n\r\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            drop(socket);
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(100),
                    listener.accept()
                )
                .await
                .is_err(),
                "输出后不得重放"
            );
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let mut config = provider(format!("http://{address}/test"));
        config.retry.transport_errors = true;
        let models = components::providers::install(&app, &[config])
            .await
            .unwrap();
        assert!(generate(models["primary/fast"].clone()).await.is_err());
        server.await.unwrap();
        assert_eq!(count.get(), 1);
        app.shutdown().await.unwrap();
    }
}
#[test]
fn version_two_strictly_separates_provider_and_model_and_rejects_legacy() {
    let mut config = serde_json::to_value(AgentSettings::demo()).unwrap();
    config["providers"] =
        serde_json::json!([provider("http://localhost/test".into())]);
    assert!(AgentSettings::parse(&config.to_string()).is_ok());
    for invalid in [
        serde_json::json!({"version":1,"roles":[],"models":[]}),
        {
            let mut value = config.clone();
            value["models"] = serde_json::json!([]);
            value
        },
        {
            let mut value = config.clone();
            value["context_limit"] = serde_json::json!(99999);
            value
        },
        {
            let mut value = config.clone();
            value["providers"][0]["models"][0]["output_limit"] =
                serde_json::json!(0);
            value
        },
        {
            let mut value = config.clone();
            value["providers"][0]["adapter_version"] = serde_json::json!(0);
            value
        },
    ] {
        assert!(
            AgentSettings::parse(&invalid.to_string()).is_err(),
            "{invalid}"
        );
    }
}
#[tokio::test]
async fn permanent_http_errors_do_not_retry_even_with_attempts_remaining() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        for status in [400, 401] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                request(&mut socket).await;
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status} Error\r\nContent-Length: 2\r\n\
                             Connection: close\r\n\r\n{{}}"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                drop(socket);
                assert!(
                    tokio::time::timeout(
                        Duration::from_millis(80),
                        listener.accept()
                    )
                    .await
                    .is_err()
                );
            });
            let app = Application::new();
            app.start().await.unwrap();
            components::adapter::install_builtin(&app).await.unwrap();
            components::model_budget::install(&app, Some(4))
                .await
                .unwrap();
            let models = components::providers::install(
                &app,
                &[provider(format!("http://{address}/test"))],
            )
            .await
            .unwrap();
            assert!(matches!(
                generate(models["primary/fast"].clone()).await,
                Err(Error::ModelHttp { status: actual, .. }) if actual == status
            ));
            server.await.unwrap();
            app.shutdown().await.unwrap();
        }
    }
}
#[tokio::test]
async fn retry_after_backoff_is_cancellable_and_does_not_start_a_second_attempt()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (signal, ready) = tokio::sync::oneshot::channel();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            request(&mut socket).await;
            socket.write_all(b"HTTP/1.1 429 Rate Limited\r\nRetry-After: 60\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
            drop(socket);
            let _ = signal.send(());
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(150),
                    listener.accept()
                )
                .await
                .is_err()
            );
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let mut config = provider(format!("http://{address}/test"));
        config.retry.max_delay_ms = 1000;
        let models = components::providers::install(&app, &[config])
            .await
            .unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let stopped = tokio::task::spawn_local(async move {
            ready.await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop.cancel();
        });
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            models["primary/fast"].generate(
                ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: None,
                    messages: vec![],
                    tools: vec![],
                    output_limit: Some(1024),
                },
                tx,
                cancel,
            ),
        )
        .await
        .unwrap();
        assert_eq!(result, Err(Error::Cancelled));
        stopped.await.unwrap();
        server.await.unwrap();
        app.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn missing_adapter_and_unknown_model_options_fail_without_a_demo_fallback()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let app = Application::new();
        app.start().await.unwrap();
        let mut config = provider("http://127.0.0.1/test".into());
        assert!(matches!(
            components::providers::install(&app, std::slice::from_ref(&config))
                .await,
            Err(Error::Configuration(_))
        ));
        components::adapter::install_builtin(&app).await.unwrap();
        config.adapter_version = 1;
        assert!(
            matches!(
                components::providers::install(
                    &app,
                    std::slice::from_ref(&config)
                )
                .await,
                Err(Error::Configuration(_))
            ),
            "主版本不匹配不能回退"
        );
        config.adapter_version = components::adapter::ADAPTER_PROTOCOL_MAJOR;
        config.models[0].parameters = serde_json::json!({"messages":[]});
        assert!(
            components::providers::install(&app, std::slice::from_ref(&config))
                .await
                .is_err()
        );
        assert!(
            app.provider(&components::model::interface("primary/fast"))
                .await
                .unwrap()
                .is_none()
        );
        config.models[0].parameters = serde_json::json!({});
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let models = components::providers::install(&app, &[config])
            .await
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(
            matches!(
                models["primary/fast"]
                    .generate(
                        ModelRequest {
                            thinking: None,
                            audit: None,
                            cache_key: None,
                            messages: vec![],
                            tools: vec![],
                            output_limit: Some(2049)
                        },
                        tx,
                        CancellationToken::new()
                    )
                    .await,
                Err(Error::InvalidArguments(_))
            ),
            "超过模型输出上限必须在网络请求前拒绝"
        );
        app.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn cancelling_a_model_waiting_for_provider_quota_does_not_send_a_request()
{
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (signal, ready) = tokio::sync::oneshot::channel();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            request(&mut socket).await;
            let _ = signal.send(());
            tokio::time::sleep(Duration::from_millis(100)).await;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SSE}",
                        SSE.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            drop(socket);
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(80),
                    listener.accept()
                )
                .await
                .is_err()
            );
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let models = components::providers::install(
            &app,
            &[provider(format!("http://{address}/test"))],
        )
        .await
        .unwrap();
        let first = models["primary/fast"].clone();
        let first =
            tokio::task::spawn_local(async move { generate(first).await });
        ready.await.unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let cancel_task = tokio::task::spawn_local(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            stop.cancel();
        });
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(
            tokio::time::timeout(
                Duration::from_millis(500),
                models["primary/large"].generate(
                    ModelRequest {
                        thinking: None,
                        audit: None,
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: Some(1024)
                    },
                    tx,
                    cancel
                )
            )
            .await
            .unwrap(),
            Err(Error::Cancelled)
        );
        cancel_task.await.unwrap();
        first.await.unwrap().unwrap();
        server.await.unwrap();
        app.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn cancelling_an_active_provider_stream_closes_the_connection_and_cleans_attempt_observers()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (signal, ready) = tokio::sync::oneshot::channel();
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            request(&mut socket).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
            let _ = signal.send(());
            let mut byte = [0];
            let count = tokio::time::timeout(
                Duration::from_secs(1),
                socket.read(&mut byte),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(count, 0, "取消后必须关闭未完成响应");
        });
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        components::model_budget::install(&app, Some(4))
            .await
            .unwrap();
        let models = components::providers::install(
            &app,
            &[provider(format!("http://{address}/test"))],
        )
        .await
        .unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let cancellation = tokio::task::spawn_local(async move {
            ready.await.unwrap();
            stop.cancel();
        });
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert_eq!(
            tokio::time::timeout(
                Duration::from_secs(1),
                models["primary/fast"].generate(
                    ModelRequest {
                        thinking: None,
                        audit: None,
                        cache_key: None,
                        messages: vec![],
                        tools: vec![],
                        output_limit: Some(1024)
                    },
                    tx,
                    cancel
                )
            )
            .await
            .unwrap(),
            Err(Error::Cancelled)
        );
        cancellation.await.unwrap();
        server.await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
    }
}
