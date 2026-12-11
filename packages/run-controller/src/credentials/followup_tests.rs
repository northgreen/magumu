//! 本地HTTP与真实测试子进程核对进程缓存、跨能力来源与重试。
use super::tests::{generate, key, server, source, source_at};
use super::*;
use crate::{
    Application, HttpModelSettings, components, discovery, knowledge::semantic,
};
use composition_compat::ExportObject;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[tokio::test]
async fn credentials_real_process_restart_reacquires_once() {
    let root = tempfile::tempdir().unwrap();
    let value = key(&root);
    let (endpoint, server) = server(value.clone(), false, 4).await;
    let mut pids = Vec::new();
    for expected in ["x", "xx"] {
        let child =
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "credentials::followup_tests::credentials_restart_helper",
                    "--ignored",
                ])
                .env("MAGUMU_CREDENTIAL_RESTART_ROOT", root.path())
                .env("MAGUMU_CREDENTIAL_RESTART_ENDPOINT", &endpoint)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
        pids.push(child.id().unwrap());
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            child.wait_with_output(),
        )
        .await
        .unwrap()
        .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!text.contains(&value));
        assert!(output.status.success(), "{text}");
        assert_eq!(
            std::fs::read_to_string(root.path().join("count")).unwrap(),
            expected
        );
    }
    assert_ne!(pids[0], pids[1]);
    server.await.unwrap();
}
#[tokio::test]
#[ignore = "由父用例在独立进程调用"]
async fn credentials_restart_helper() {
    let root = std::path::PathBuf::from(
        std::env::var_os("MAGUMU_CREDENTIAL_RESTART_ROOT").unwrap(),
    );
    let value =
        format!("credential-{}", root.file_name().unwrap().to_string_lossy());
    let settings = HttpModelSettings {
        name: "restart".into(),
        model: "local".into(),
        endpoint: std::env::var("MAGUMU_CREDENTIAL_RESTART_ENDPOINT").unwrap(),
        api_key_env: None,
        api_key: Some(source_at(&root, &value)),
        timeouts: crate::ModelTimeouts::default(),
    };
    generate(&HttpModel::new(&settings).unwrap()).await;
    generate(&HttpModel::new(&settings).unwrap()).await;
}

async fn receive(socket: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let size = socket.read(&mut chunk).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&chunk[..size]);
        if let Some(end) =
            bytes.windows(4).position(|window| window == b"\r\n\r\n")
        {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let size = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|size| size.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if bytes.len() >= end + 4 + size {
                return String::from_utf8(bytes).unwrap();
            }
        }
    }
}
fn serve(
    listener: TcpListener,
    value: String,
    replies: Vec<(u16, String)>,
) -> tokio::task::JoinHandle<Vec<String>> {
    tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, body) in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = receive(&mut socket).await;
            assert!(request.contains(&format!("Bearer {value}")));
            requests.push(request);
            socket.write_all(format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
            ).as_bytes()).await.unwrap();
        }
        requests
    })
}
fn provider(
    address: std::net::SocketAddr,
    source: CredentialSource,
    adapter: &str,
) -> crate::ProviderConfig {
    serde_json::from_value(json!({
        "name": "local", "adapter": adapter,
        "endpoint": format!("http://{address}/test"), "api_key": source,
        "discovery": {"endpoint": format!("http://{address}/models")},
        "retry": {"max_attempts": 2, "initial_delay_ms":1, "max_delay_ms":1},
        "models": [{"name":"test", "model":"local", "context_length":8192}]
    }))
    .unwrap()
}
async fn application(
    provider: &crate::ProviderConfig,
) -> (Application, crate::Models) {
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(provider))
            .await
            .unwrap();
    (app, models)
}
#[tokio::test]
async fn credentials_argv_503_retry_only_once_chat_and_responses() {
    tokio::time::timeout(std::time::Duration::from_secs(15), tokio::task::LocalSet::new().run_until(async {
        for adapter in [components::adapter::OPENAI, components::adapter::RESPONSES] {
            let root = tempfile::tempdir().unwrap();
            let value = key(&root);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let provider = provider(listener.local_addr().unwrap(), source(&root, &value), adapter);
            let terminal = if adapter == components::adapter::RESPONSES {
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n"
            } else { "data: [DONE]\n\n" };
            let server = serve(listener, value, vec![(503, "{}".into()), (200, terminal.into())]);
            let (app, models) = application(&provider).await;
            models["local/test"].estimate(crate::TokenInput::Text("query".into())).await.unwrap();
            assert!(!root.path().join("count").exists());
            generate(models["local/test"].as_ref()).await;
            assert_eq!(server.await.unwrap().len(), 2);
            assert_eq!(std::fs::read_to_string(root.path().join("count")).unwrap(), "x");
            drop(models);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    })).await.unwrap();
}

#[tokio::test]
async fn credentials_semantic_discovery_and_chat_share_literal_and_argv() {
    tokio::time::timeout(std::time::Duration::from_secs(15), tokio::task::LocalSet::new().run_until(async {
        for command in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let value = key(&root);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let source = if command { source(&root, &value) } else { CredentialSource::Literal(value.clone()) };
            let provider = provider(address, source, components::adapter::OPENAI);
            let server = serve(listener, value.clone(), vec![
                (200, json!({"model":"embedding", "data":[{"index":0,"embedding":[1.0,0.0]}],"usage":{"prompt_tokens":1}}).to_string()),
                (200, json!({"results":[{"index":0}],"usage":{"total_tokens":1}}).to_string()),
                (503, "{}".into()),
                (200, json!({"data":[{"id":"candidate"}]}).to_string()),
                (200, "data: [DONE]\n\n".into()),
            ]);
            let (app, models) = application(&provider).await;
            app.install::<semantic::SemanticProvider>(semantic::SemanticProviderInputs {
                application: app.clone(), providers: vec![provider.clone()],
            }).await.unwrap();
            let identity = semantic::SemanticProvider::contract().interface;
            let scope = app.scope("credentials.semantic", vec![identity.key()]).await.unwrap();
            let client = semantic::SemanticProviderClient::new(
                scope.require(&identity.key()).await.unwrap(), scope.context(),
            ).unwrap();
            let cancel = CancellationToken::new();
            let (control, guard) = components::control::export(&app.executor(), scope.context(), &cancel).unwrap();
            let cache = tempfile::tempdir().unwrap();
            protect_source(provider.api_key.as_ref()).unwrap();
            assert!(discovery::cache::load(cache.path(), &provider).unwrap().is_none());
            components::model_directory::snapshot(&app).await.unwrap();
            assert!(!root.path().join("count").exists());
            let reply = client.embed(semantic::EmbedRequest {
                provider: provider.name.clone(), endpoint: format!("http://{address}/embedding"),
                model: "embedding".into(), dimensions:2, generation:1, text:"query".into(),
            }, composition_compat::ObjectRef::new(control.clone()).unwrap()).await.unwrap().unwrap();
            assert_eq!(reply.vector, vec![1.0,0.0]);
            let reply = client.rerank(semantic::RerankRequest {
                provider: provider.name.clone(), endpoint: format!("http://{address}/rerank"),
                model: "rerank".into(), generation:1, query:"query".into(), documents: vec!["candidate".into()],
            }, composition_compat::ObjectRef::new(control).unwrap()).await.unwrap().unwrap();
            assert_eq!(reply.order, vec![0]);
            let candidates = discovery::cache::refresh(&app, cache.path(), &provider, cancel.clone()).await.unwrap();
            assert_eq!(candidates.candidates.models[0].id, "candidate");
            generate(models["local/test"].as_ref()).await;
            assert_eq!(server.await.unwrap().len(), 5);
            if command { assert_eq!(std::fs::read_to_string(root.path().join("count")).unwrap(), "x"); }
            assert_eq!(redact(&value), "[REDACTED]");
            let reflected = discovery::Candidates {
                models: vec![discovery::Candidate { id: value.clone() }], pages: 1,
            };
            assert!(matches!(discovery::cache::store(cache.path(), &provider, reflected), Err(Error::Protocol(_))));
            for entry in std::fs::read_dir(cache.path()).unwrap() {
                let body = std::fs::read_to_string(entry.unwrap().path()).unwrap();
                assert!(!body.contains(&value));
                assert!(!body.contains("python3"));
            }
            drop(guard);
            scope.close().await.unwrap();
            drop(models);
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        }
    })).await.unwrap();
}
use crate::test_model_support::HttpModel;
