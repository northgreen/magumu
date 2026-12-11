//! 本地HTTP请求与真实Coordinator/Journal验证，不访问付费模型。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut block = [0; 4096];
        let count = socket.read(&mut block).await.unwrap();
        assert!(count > 0, "请求必须完整发送");
        bytes.extend_from_slice(&block[..count]);
        let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        else {
            continue;
        };
        let length: usize = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("content-length:")
                    .map(|value| value.trim().parse().unwrap())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}
async fn reply(socket: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
#[tokio::test]
async fn provider_retries_preserve_cache_key_and_real_sse_usage() {
    tokio::task::LocalSet::new()
        .run_until(provider_scenario())
        .await;
}
async fn provider_scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(async move {
        let mut requests = Vec::new();
        for index in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            requests.push(read_request(&mut socket).await);
            if index == 0 {
                reply(&mut socket, "503 Service Unavailable", "").await;
                continue;
            }
            let usage = json!({"choices":[],"usage":{
                "prompt_tokens":100,"completion_tokens":4,
                "prompt_tokens_details":{"cached_tokens":60,"cache_write_tokens":10}
            }});
            let body = format!(
                "data: {usage}\n\ndata: {usage}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]})
            );
            reply(&mut socket, "200 OK", &body).await;
        }
        requests
    });
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name":"local", "adapter":"openai-chat-completions",
        "endpoint":format!("http://{address}/v1/chat/completions"),
        "options":{"prompt_cache":{
            "retention":"long", "key_mode":"enabled", "long_retention":true
        }},
        "retry":{"max_attempts":2,"initial_delay_ms":1,"max_delay_ms":1},
        "models":[{"name":"test","model":"remote","context_length":32768,
            "max_output_tokens":4096}]
    }))
    .unwrap();
    provider.validate().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    components::model_budget::install(&app, Some(4))
        .await
        .unwrap();
    let models = components::providers::install(&app, &[provider])
        .await
        .unwrap();
    for _ in 0..2 {
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        models["local/test"]
            .generate(
                ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: prompt_cache_scope("project", 4, "conversation"),
                    messages: vec![Message::text("user", "question")],
                    tools: vec![],
                    output_limit: Some(20),
                },
                tx,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mut reported = Vec::new();
        while let Some(event) = rx.recv().await {
            if let ModelEvent::UsageDetails(usage) = event {
                reported.push(usage);
            }
        }
        assert_eq!(
            reported.len(),
            2,
            "保留供应商两个绝对快照，由Coordinator去重"
        );
        assert_eq!(reported[0].cache_read, Some(60));
        assert_eq!(reported[0].cache_write, Some(10));
        assert_eq!(reported[0].input, 100);
        let name = components::model::interface("local/test");
        let scope = app
            .scope("calibration.acceptance", vec![name.clone()])
            .await
            .unwrap();
        let object = scope.require(&name).await.unwrap();
        let mut identity = components::model::contract("local/test").interface;
        identity.major = 6;
        let counter = components::model::ModelServiceClient::new_at(
            object,
            scope.context(),
            identity,
        )
        .unwrap();
        let counted = counter
            .tokens(TokenInput::Request {
                messages: vec![Message::text("user", "question")],
                tools: vec![],
            })
            .await
            .unwrap();
        assert_eq!(counted, 100, "真实 HTTP usage 锚点包含缓存输入一次");
        scope.close().await.unwrap();
    }
    let requests = server.await.unwrap();
    for request in &requests {
        assert_eq!(
            request["prompt_cache_key"],
            requests[0]["prompt_cache_key"]
        );
        assert_eq!(request["prompt_cache_retention"], "24h");
        assert_eq!(request["stream_options"]["include_usage"], true);
        assert_eq!(request["messages"][0]["content"], "question");
    }
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

struct RecordingModel {
    keys: Rc<RefCell<Vec<Option<String>>>>,
    requests: Rc<RefCell<Vec<ModelRequest>>>,
}
impl Model for RecordingModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request.clone());
        self.keys.borrow_mut().push(request.cache_key);
        Box::pin(async move {
            let usage = ModelUsage {
                input: 100,
                output: 4,
                cache_read: Some(60),
                cache_write: Some(10),
                reasoning: Some(2),
            };
            for event in [
                ModelEvent::UsageDetails(usage.clone()),
                ModelEvent::UsageDetails(usage),
                ModelEvent::Text("done".into()),
                ModelEvent::Finished,
            ] {
                events.send(event).await.map_err(|_| Error::Cancelled)?;
            }
            Ok(())
        })
    }
}
async fn run_turn(client: &Client, agent: u64) -> Snapshot {
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "cache".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = client.snapshot().await.unwrap();
            let execution = &state.turns[&turn].execution;
            assert_ne!(
                execution.state,
                TaskState::Failed,
                "{:?}",
                execution.error
            );
            if execution.state == TaskState::Completed
                && state.agents[&agent].current.is_none()
            {
                return state;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn session_cache_identity_and_absolute_usage_survive_journal_restart() {
    tokio::task::LocalSet::new()
        .run_until(recovery_scenario())
        .await;
}
async fn recovery_scenario() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("journal.jsonl");
    let keys = Rc::new(RefCell::new(Vec::new()));
    let requests = Rc::new(RefCell::new(Vec::new()));
    let model = Rc::new(RecordingModel {
        keys: keys.clone(),
        requests: requests.clone(),
    }) as Rc<dyn Model>;
    let models = BTreeMap::from([("test".into(), model)]);
    let (journal, snapshot) = Journal::open(&path).unwrap();
    let client = start(
        AgentSettings::demo(),
        models.clone(),
        Tools::default(),
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "cache".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: directory.path().into(),
        })
        .await
        .unwrap();
    run_turn(&client, agent).await;
    let state = run_turn(&client, agent).await;
    assert!(keys.borrow()[0].is_some());
    assert_eq!(keys.borrow()[0], keys.borrow()[1], "不同Run保持同会话身份");
    for run in state.runs.values() {
        assert_eq!(run.state, RunState::Completed);
        assert_eq!(run.input_tokens, 100, "重复usage不能使总量翻倍");
        assert_eq!(run.output_tokens, 4, "推理分项不能额外累加到输出");
        assert_eq!(run.requests[0].usage.as_ref().unwrap().reasoning, Some(2));
        assert_eq!(
            run.requests[0].usage.as_ref().unwrap().cache_read,
            Some(60)
        );
    }
    client.shutdown().await.unwrap();
    let (journal, snapshot) = Journal::open(&path).unwrap();
    assert_eq!(
        snapshot.runs.values().next().unwrap().requests[0].usage,
        state.runs.values().next().unwrap().requests[0].usage
    );
    let client = start(
        AgentSettings::demo(),
        models,
        Tools::default(),
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    run_turn(&client, agent).await;
    assert_eq!(keys.borrow()[0], keys.borrow()[2], "恢复不能生成新的缓存键");
    {
        let requests = requests.borrow();
        for pair in requests.windows(2) {
            let previous = &pair[0].messages;
            assert_eq!(
                &previous[..previous.len() - 1],
                &pair[1].messages[..previous.len() - 1],
                "跨Run和恢复复用的必须是实际前缀，不只是同一个缓存键"
            );
        }
    }
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn clear_rotates_real_http_cache_and_keeps_original_history_queryable() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let archived_run = Rc::new(std::cell::Cell::new(0));
        let query_run = archived_run.clone();
        let server = tokio::task::spawn_local(async move {
            let mut requests = vec![];
            for index in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                requests.push(read_request(&mut socket).await);
                let delta = if index == 2 {
                    json!({"tool_calls":[{"index":0,"id":"archive", "type":"function",
                        "function":{"name":"history.read", "arguments":json!({
                            "run": query_run.get(), "message_start": 0, "message_limit": 20
                        }).to_string()}}]})
                } else {
                    json!({"content": if index == 0 { "ARCHIVED_OLD_SENTINEL" } else { "new-session" }})
                };
                let finish = if index == 2 { "tool_calls" } else { "stop" };
                let body = format!("data: {}\n\ndata: [DONE]\n\n", json!({
                    "choices":[{"delta":delta,"finish_reason":finish}]
                }));
                reply(&mut socket, "200 OK", &body).await;
            }
            requests
        });
        let provider: ProviderConfig = serde_json::from_value(json!({
            "name":"clear", "adapter":"openai-chat-completions",
            "endpoint":format!("http://{address}/v1/chat/completions"),
            "options":{"prompt_cache":{"key_mode":"enabled"}},
            "models":[{"name":"fixture","model":"remote","context_length":32768,
                "max_output_tokens":4096}]
        })).unwrap();
        let app = Application::new();
        app.start().await.unwrap();
        components::adapter::install_builtin(&app).await.unwrap();
        let models = components::providers::install(&app, &[provider]).await.unwrap();
        let path = root.path().join("clear.jsonl");
        let (journal, snapshot) = Journal::open(&path).unwrap();
        let client = start_in_application(app.clone(), AgentSettings::demo(), models,
            Tools::default(), journal, snapshot).unwrap().client;
        let agent = client.command(Command::CreateAgent {
            name: "clear".into(), role: "reviewer".into(), model: "clear/fixture".into(),
            workspace: root.path().into(),
        }).await.unwrap();
        let before = run_turn(&client, agent).await;
        archived_run.set(*before.runs.keys().next().unwrap());
        let old = before.agents[&agent].session;
        let new = client.command(Command::ClearSession { agent }).await.unwrap();
        assert_ne!(old, new);
        run_turn(&client, agent).await;
        let after = run_turn(&client, agent).await;
        let requests = tokio::time::timeout(Duration::from_secs(10), server).await.unwrap().unwrap();
        assert_ne!(requests[0]["prompt_cache_key"], requests[1]["prompt_cache_key"]);
        assert!(!requests[1]["messages"].to_string().contains("ARCHIVED_OLD_SENTINEL"));
        assert!(requests[3]["messages"].to_string().contains("ARCHIVED_OLD_SENTINEL"), "{}", requests[3]["messages"]);
        assert_eq!(after.sessions[&old].messages, before.sessions[&old].messages);
        assert_eq!(after.agents[&agent].role, before.agents[&agent].role);
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
        let (_journal, restored) = Journal::open(&path).unwrap();
        assert!(restored.sessions[&old].messages.iter().any(|m| m.content.contains("ARCHIVED_OLD_SENTINEL")));
        assert_eq!(restored.agents[&agent].session, new);
    }).await;
}
