//! 实际Provider→工具授权→异步embedding/rerank→模型下一请求，全程回环HTTP。
use magumu_context::RecoveryStateExt;
use magumu_run_controller::knowledge::{KnowledgeBackground, KnowledgeRuntime};
use magumu_run_controller::retrieval::{RetrievalConfig, SemanticModel};
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

async fn read(socket: &mut tokio::net::TcpStream) -> (String, Value) {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let size: usize = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + size {
                let path = header
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .into();
                return (
                    path,
                    serde_json::from_slice(&bytes[end + 4..end + 4 + size])
                        .unwrap(),
                );
            }
        }
    }
}
async fn reply(
    socket: &mut tokio::net::TcpStream,
    content_type: &str,
    body: String,
) {
    let header = format!(
        concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\n",
            "Content-Length: {}\r\nConnection: close\r\n\r\n"
        ),
        content_type,
        body.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}
fn semantic(base: &str, model: &str, path: &str) -> SemanticModel {
    SemanticModel {
        provider: "local".into(),
        endpoint: format!("{base}/{path}"),
        model: model.into(),
        interface: "knowledge.semantic/v1".into(),
        dimensions: 2,
        generation: 1,
        timeout_ms: 3000,
        max_input_bytes: 4096,
        window_ms: 86400000,
        window_tokens: 65536,
        window_money_micros: 0,
        price_per_million_micros: 0,
    }
}
fn call(name: &str, arguments: Value) -> Value {
    json!({
        "tool_calls": [{
            "index": 0,
            "id": name,
            "type": "function",
            "function": {
                "name": name,
                "arguments": arguments.to_string(),
            },
        }],
    })
}
fn chat_delta(chat: u32, request: &Value) -> Value {
    match chat {
        1 => call(
            "ctx_memory",
            json!({
                "action": "write",
                "content": "Alpha retained system fact",
            }),
        ),
        2 => {
            // 写入结果已交给模型；先真实回收它，再验证未可见候选的语义路径。
            let mut delta = call("ctx_reduce", json!({"message": 3}));
            delta["content"] = json!("padding ".repeat(700));
            delta
        }
        3 => json!({"content":"REDUCTION_QUEUED"}),
        4 => call(
            "ctx_search",
            json!({
                "query": "unmatched semantic query",
                "sources": ["memory"],
            }),
        ),
        5 => {
            let output = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .unwrap()["content"]
                .as_str()
                .unwrap();
            assert!(output.starts_with("[source session="));
            let output = output.split_once('\n').unwrap().1;
            let result: Value = serde_json::from_str(output)
                .unwrap_or_else(|error| panic!("{error}: {output}"));
            assert_eq!(
                result["result"]["entries"][0]["content"],
                "Alpha retained system fact"
            );
            json!({"content": "SEMANTIC_INTEGRATION_OK"})
        }
        _ => panic!("意外重放聊天请求"),
    }
}
async fn serve(
    listener: tokio::net::TcpListener,
    counter: Rc<Cell<u32>>,
    pending: mpsc::Sender<oneshot::Sender<()>>,
) {
    let mut chat = 0;
    for _ in 0..8 {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (path, request) = read(&mut socket).await;
        counter.set(counter.get() + 1);
        match path.as_str() {
            "/embeddings" => {
                assert_eq!(request["model"], "embedding-local");
                assert!(request.get("messages").is_none());
                // 完整请求已到达；测试完成snapshot后才允许写响应头及正文。
                let (release, released) = oneshot::channel();
                pending.send(release).await.unwrap();
                released.await.expect("snapshot验证后必须释放embedding响应");
                let body = json!({
                    "model": "embedding-local",
                    "data": [{
                        "index": 0,
                        "embedding": [1.0, 0.1],
                    }],
                    "usage": {"prompt_tokens": 4},
                });
                reply(&mut socket, "application/json", body.to_string()).await;
            }
            "/rerank" => {
                assert_eq!(
                    request["documents"][0],
                    "Alpha retained system fact"
                );
                let body = json!({
                    "results": [{"index": 0}],
                    "usage": {"total_tokens": 5},
                });
                reply(&mut socket, "application/json", body.to_string()).await;
            }
            "/chat" => {
                chat += 1;
                let delta = chat_delta(chat, &request);
                let frame = json!({
                    "choices": [{
                        "delta": delta,
                        "finish_reason": if matches!(chat, 1 | 2 | 4) {
                            "tool_calls"
                        } else {
                            "stop"
                        },
                    }],
                    "usage": {
                        "prompt_tokens": 30,
                        "completion_tokens": 10,
                    },
                });
                reply(
                    &mut socket,
                    "text/event-stream",
                    format!("data: {frame}\n\ndata: [DONE]\n\n"),
                )
                .await;
            }
            _ => panic!("未授权端点{path}"),
        }
    }
    assert_eq!(chat, 5);
}
fn configuration(base: &str) -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.roles[0].confirm_write = false;
    // 仅冻结本场景使用的知识工具，避免无关Schema触发预算重建边界。
    config.roles[0].tools = ["ctx_memory", "ctx_search", "ctx_reduce"]
        .map(String::from)
        .into();
    config.providers = vec![ProviderConfig {
        name: "local".into(),
        adapter: components::adapter::OPENAI.into(),
        adapter_version: components::adapter::ADAPTER_PROTOCOL_MAJOR,
        endpoint: format!("{base}/chat"),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
        retry: Default::default(),
        max_concurrent: 1,
        options: json!({}),
        discovery: None,
        models: vec![ModelConfig {
            prompt_file: None,
            tools: None,
            thinking_levels: None,
            input_modalities: None,
            name: "chat".into(),
            model: "chat-local".into(),
            context_length: 32768,
            max_output_tokens: Some(1024),
            output_limit: None,
            output_reserve: None,
            parameters: json!({}),
        }],
    }];
    config.retrieval = RetrievalConfig {
        embedding: Some(semantic(base, "embedding-local", "embeddings")),
        rerank: Some(semantic(base, "rerank-local", "rerank")),
        ..Default::default()
    };
    // 配置经真正的严格磁盘格式解析入口，不只验证程序内构造。
    AgentSettings::parse(&serde_json::to_string(&config).unwrap()).unwrap()
}
/// 每个通知对应尚未释放的真实HTTP响应，snapshot完成后才交回释放权。
async fn snapshot_while_pending(
    client: Client,
    mut pending: mpsc::Receiver<oneshot::Sender<()>>,
) -> u32 {
    let mut responses = 0;
    while let Some(release) = pending.recv().await {
        client.snapshot().await.unwrap();
        responses += 1;
        release.send(()).expect("embedding服务端必须仍在等待释放");
    }
    responses
}

async fn until_complete(client: &Client, turn: Id) {
    loop {
        let snapshot = client.snapshot().await.unwrap();
        if snapshot.turns[&turn].execution.state == TaskState::Completed {
            return;
        }
        assert_ne!(
            snapshot.turns[&turn].execution.state,
            TaskState::Failed,
            "{:?}",
            snapshot.turns[&turn].execution.error
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}
#[tokio::test]
async fn application_semantic_search_keeps_actor_responsive() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::task::LocalSet::new().run_until(check_application()),
    )
    .await
    .expect("语义HTTP握手、Actor执行及回收必须在总时限内完成");
}
async fn check_application() {
    // 准备：唯一临时库与本地监听器，不访问用户状态或真实凭据。
    let root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Rc::new(Cell::new(0));
    let (pending, pending_requests) = mpsc::channel(1);
    let server =
        tokio::task::spawn_local(serve(listener, seen.clone(), pending));
    let config = configuration(&base);
    let runtime = KnowledgeRuntime::open(
        &root.path().join("knowledge.sqlite3"),
        magumu_knowledge::ProjectIdentity {
            repository: "fixture".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let models = components::providers::install(&app, &config.providers)
        .await
        .unwrap();
    let started = start_with_knowledge(
        app.clone(),
        config.clone(),
        models,
        Tools::default(),
        Journal::memory(),
        Snapshot::default(),
        runtime.clone(),
    )
    .unwrap();
    let client = started.client;
    let pending_snapshots = tokio::task::spawn_local(snapshot_while_pending(
        client.clone(),
        pending_requests,
    ));
    let background = KnowledgeBackground::start(
        runtime.clone(),
        started.runtime,
        magumu_run_controller::knowledge::KnowledgeSettings::new(
            Default::default(),
            &config,
        ),
        root.path().into(),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(seen.get(), 0, "显式搜索前零语义/维护HTTP");

    // 触发：真实agent写事实并回收结果，再请求无字面命中的语义检索。
    let agent = client
        .command(Command::CreateAgent {
            name: "semantic".into(),
            role: "implementer".into(),
            model: "local/chat".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "record and retrieve".into(),
            blocks: vec![],
        })
        .await
        .unwrap();

    // 缓存窗口只排队；明确刷新后再检索，不能假定ctx_reduce立刻回收。
    until_complete(&client, turn).await;
    let queued = client.snapshot().await.unwrap();
    let queued_session = &queued.sessions[&queued.agents[&agent].session];
    assert!(!queued_session.recovery.hidden(3));
    assert!(
        queued.runs.values().any(|run| run.text
            == format!("{}REDUCTION_QUEUED", "padding ".repeat(700)))
    );
    let raw_digest = digest(&queued_session.messages);
    let before_flush = seen.get();
    client
        .command(Command::FlushContext { agent })
        .await
        .unwrap();
    let flushed = client.snapshot().await.unwrap();
    let state = &flushed.sessions[&flushed.agents[&agent].session];
    assert_eq!(digest(&state.messages), raw_digest);
    assert!(state.recovery.materialized.is_none());
    assert_eq!(seen.get(), before_flush, "flush本身不能发起模型或语义请求");
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "retrieve after flush".into(),
            blocks: vec![],
        })
        .await
        .unwrap();

    // 断言：实际聊天请求携带语义证据；在途embedding时Actor仍响应输入。
    until_complete(&client, turn).await;
    let snapshot = client.snapshot().await.unwrap();
    assert!(
        snapshot
            .runs
            .values()
            .any(|run| run.text == "SEMANTIC_INTEGRATION_OK")
    );
    let session = &snapshot.sessions[&snapshot.agents[&agent].session];
    assert!(session.recovery.hidden(3));
    assert_eq!(runtime.status().unwrap().spending.recorded_input_tokens, 13);
    server.await.unwrap();
    assert!(
        pending_snapshots.await.unwrap() > 0,
        "必须观察到在途语义HTTP"
    );

    // 回收：先停止知识后台，再排空业务与所有组件调用端点。
    background.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
