//! 独立子进程验证显式凭据恢复和坏候选保旧；只使用回环端点。
use super::*;

const VARIABLE: &str = "MAGUMU_PROVIDER_RELOAD_CREDENTIAL_2026";
const SENTINEL: &str = "reload-secret-sentinel-2026";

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
    assert!(output.status.success(), "{text}");
}

#[test]
#[ignore = "父测试创建独立环境进程"]
fn reload_child() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, reload_scenario());
}

async fn reload_scenario() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    magumu_agent::components::adapter::install_builtin(&app)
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
        Config::demo(),
        Models::new(),
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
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
            .contains("已停用")
    );
    let inventory = manager.list().await.unwrap();
    assert!(matches!(inventory.providers[0].state,
        inventory::ProviderState::MissingCredential(ref name) if name == VARIABLE));
    assert!(manager.reload_provider(&provider.name).await.is_err());
    // SAFETY: 本测试由独立子进程运行；仅当前线程 LocalSet 工作，尚未发起
    // HTTP/DNS 或阻塞任务；测试主线程仅等待结果，没有并发环境读写。
    unsafe { std::env::set_var(VARIABLE, SENTINEL) };
    assert!(
        manager
            .reload_provider(&provider.name)
            .await
            .unwrap()
            .contains("已加载")
    );
    let interface = magumu_agent::components::model::interface("reload/model");
    let original = app.provider(&interface).await.unwrap().unwrap();
    assert_eq!(
        manager.list().await.unwrap().providers[0].state,
        inventory::ProviderState::Available
    );
    // 同一隔离进程、同一线程边界；此时仍未生成或启动 DNS/阻塞任务。
    // SAFETY: the variable is test-owned and no concurrent reader exists at
    // this point in the isolated test process.
    unsafe { std::env::remove_var(VARIABLE) };
    assert!(manager.reload_provider(&provider.name).await.is_err());
    let retained = app.provider(&interface).await.unwrap().unwrap();
    assert_eq!(retained.fiber, original.fiber);
    assert_eq!(retained.epoch, original.epoch);
    assert_eq!(
        manager.list().await.unwrap().providers[0].state,
        inventory::ProviderState::Available
    );
    assert!(client.snapshot().await.unwrap().runs.is_empty());
    retained_client_still_generates(&app, listener).await;
    client.shutdown().await.unwrap();
    drop(manager);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn retained_client_still_generates(
    app: &Application,
    listener: tokio::net::TcpListener,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = tokio::task::spawn_local(async move {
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
                        .contains(&format!("authorization: bearer {SENTINEL}"))
                );
                if bytes.len() >= end + 4 + length {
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
    });
    let model =
        magumu_agent::components::model::client(app.clone(), "reload/model");
    let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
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
        .await
        .unwrap();
    assert!(
        matches!(receiver.recv().await, Some(ModelEvent::Text(text)) if text == "retained")
    );
    server.await.unwrap();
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
