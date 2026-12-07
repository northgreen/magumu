//! 独立子进程验证显式凭据恢复和坏候选保旧；只使用回环端点。
use super::*;

const VARIABLE: &str = "MAGUMU_PROVIDER_RELOAD_CREDENTIAL_2026";
const SENTINEL: &str = "reload-secret-sentinel-2026";
const UPDATED: &str = "reload-updated-sentinel-2026";

#[test]
fn credential_reload_runs_in_an_isolated_process() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "components::provider_management_tests::reload_child",
            "--ignored",
        ])
        .env_remove(VARIABLE)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(!text.contains(SENTINEL), "凭据泄漏");
    assert!(!text.contains(UPDATED), "更新凭据泄漏");
    assert!(output.status.success(), "{text}");
}

#[test]
#[ignore = "父测试创建独立环境进程"]
fn reload_child() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            reload_scenario(),
        )
        .await
        .unwrap();
    });
}

async fn reload_scenario() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    magumu_run_controller::components::adapter::install_builtin(&app)
        .await
        .unwrap();
    let tools = Tools::in_application(app.clone());
    let manager = Manager::install(app.clone(), tools.clone()).await.unwrap();
    manager.protect_credentials_with(Rc::new(|_| Ok(())));
    let mut provider = fixture();
    provider.endpoint =
        format!("http://{}/chat", listener.local_addr().unwrap());
    let client = start_in_application(
        app.clone(),
        magumu_run_controller::AgentSettings::demo(),
        Models::new(),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    client.snapshot().await.unwrap();
    manager.set_client(client.clone(), &[]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider.json");
    std::fs::write(&path, serde_json::to_vec(&provider).unwrap()).unwrap();
    assert!(
        manager
            .load_provider(&path)
            .await
            .unwrap()
            .contains("已加载")
    );
    let inventory = manager.list().await.unwrap();
    assert_eq!(
        inventory.providers[0].state,
        inventory::ProviderState::Available
    );
    let interface =
        magumu_run_controller::components::model::interface("reload/model");
    let original = app.provider(&interface).await.unwrap().unwrap();
    assert_missing_credential(&app, &listener).await;
    assert!(
        manager
            .reload_provider(&provider.name)
            .await
            .unwrap()
            .contains("凭据更新请重启")
    );
    // SAFETY: 本测试由独立子进程运行；仅当前线程 LocalSet 工作，尚未发起
    // HTTP/DNS 或阻塞任务；测试主线程仅等待结果，没有并发环境读写。
    unsafe { std::env::set_var(VARIABLE, SENTINEL) };
    assert!(
        manager
            .reload_provider(&provider.name)
            .await
            .unwrap()
            .contains("凭据更新请重启")
    );
    assert_eq!(
        manager.list().await.unwrap().providers[0].state,
        inventory::ProviderState::Available
    );
    // 同一隔离进程、同一线程边界；生成在凭据边界返回，尚未联网。
    // SAFETY: the variable is test-owned and no concurrent reader exists at
    // this point in the isolated test process.
    unsafe { std::env::remove_var(VARIABLE) };
    assert!(
        manager
            .reload_provider(&provider.name)
            .await
            .unwrap()
            .contains("凭据更新请重启")
    );
    assert_missing_credential(&app, &listener).await;
    // SAFETY: 缺凭据请求在联网前返回；独立进程仅当前线程读写环境。
    unsafe { std::env::set_var(VARIABLE, UPDATED) };
    retained_client_still_generates(&app, &listener).await;
    // SAFETY: 独立子进程使用当前线程运行时；上次请求已完整结束，
    // 回环 IP 请求仅在 LocalSet 执行，未启动 DNS 或阻塞环境读取任务。
    unsafe { std::env::set_var(VARIABLE, SENTINEL) };
    assert!(
        manager
            .reload_provider(&provider.name)
            .await
            .unwrap()
            .contains("凭据更新请重启")
    );
    let cached = app.provider(&interface).await.unwrap().unwrap();
    assert_eq!(cached.fiber, original.fiber);
    assert_eq!(cached.epoch, original.epoch);
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(30),
            listener.accept(),
        )
        .await
        .is_err()
    );
    // 有效 reload 后仍发送 UPDATED 缓存；每次调用仅回执一个完整请求。
    retained_client_still_generates(&app, &listener).await;
    // 坏候选须在发布前拒绝，活跃实例与成功缓存继续服务。
    let mut bad = provider.clone();
    bad.options = serde_json::json!({"unknown_option": true});
    manager
        .providers
        .borrow_mut()
        .insert(provider.name.clone(), bad);
    assert!(matches!(
        manager.reload_provider(&provider.name).await,
        Err(Error::Configuration(_))
    ));
    let retained = app.provider(&interface).await.unwrap().unwrap();
    assert_eq!(retained.fiber, original.fiber);
    assert_eq!(retained.epoch, original.epoch);
    assert_eq!(
        manager.list().await.unwrap().providers[0].state,
        inventory::ProviderState::Available
    );
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    retained_client_still_generates(&app, &listener).await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(30),
            listener.accept(),
        )
        .await
        .is_err()
    );
    client.shutdown().await.unwrap();
    drop(manager);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn retained_client_still_generates(
    app: &Application,
    listener: &tokio::net::TcpListener,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            let mut block = [0; 4096];
            let count = socket.read(&mut block).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&block[..count]);
            if let Some(end) =
                bytes.windows(4).position(|part| part == b"\r\n\r\n")
            {
                let headers =
                    String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length: ")
                            .map(|value| value.parse().unwrap())
                    })
                    .unwrap();
                assert!(
                    headers
                        .contains(&format!("authorization: bearer {UPDATED}"))
                );
                if bytes.len() >= end + 4 + length {
                    let body: serde_json::Value = serde_json::from_slice(
                        &bytes[end + 4..end + 4 + length],
                    )
                    .unwrap();
                    assert_eq!(body["model"], "model");
                    assert_eq!(body["messages"][0]["content"], "test");
                    break;
                }
            }
        }
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"retained\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    };
    let (result, ()) = tokio::join!(generate(app), server);
    let mut receiver = result.unwrap();
    assert!(
        matches!(receiver.recv().await, Some(ModelEvent::Text(text)) if text == "retained")
    );
}

async fn assert_missing_credential(
    app: &Application,
    listener: &tokio::net::TcpListener,
) {
    assert!(matches!(
        generate(app).await,
        Err(Error::Credential(
            magumu_session_api::credentials::CredentialFailure::MissingEnvironment
        ))
    ));
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(30),
            listener.accept(),
        )
        .await
        .is_err()
    );
}

async fn generate(
    app: &Application,
) -> Result<tokio::sync::mpsc::Receiver<ModelEvent>> {
    let model = magumu_run_controller::components::model::client(
        app.clone(),
        "reload/model",
    );
    let (sender, receiver) = tokio::sync::mpsc::channel(16);
    model
        .generate(
            ModelRequest {
                audit: None,
                thinking: None,
                cache_key: None,
                messages: vec![Message::text("user", "test")],
                tools: vec![],
                output_limit: Some(128),
            },
            sender,
            tokio_util::sync::CancellationToken::new(),
        )
        .await?;
    Ok(receiver)
}

fn fixture() -> ProviderConfig {
    serde_json::from_value(serde_json::json!({
        "name": "reload",
        "adapter": "openai-chat-completions",
        "endpoint": "http://127.0.0.1:9/unused",
        "api_key_env": VARIABLE,
        "models": [{
            "model": "model",
            "context_length": 32768,
        }],
    }))
    .unwrap()
}
