//! 本地HTTP模型→真实Worker→MCP进程→模型续写及字段deny的可观察闭环。
use magumu_mcp::{Lifecycle, StdioSettings, bridge::Bridge, component::*};
use magumu_run_controller::{permission::*, *};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

async fn request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
        assert!(bytes.len() < 1024 * 1024);
        let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        else {
            continue;
        };
        let headers = std::str::from_utf8(&bytes[..end]).unwrap();
        assert_eq!(
            headers.lines().next(),
            Some("POST /v1 HTTP/1.1"),
            "模型请求路径必须与显式endpoint一致"
        );
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}
async fn respond(socket: &mut TcpStream, event: Value) {
    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
         Content-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
async fn model(listener: TcpListener, deny: bool) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let body = request(&mut socket).await;
    let tool = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| {
            tool["function"]["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("t_6d63702e"))
        })
        .expect("模型实际工具目录应含批准的MCP工具");
    let name = tool["function"]["name"].as_str().unwrap();
    // 实际HTTP模型收到完整$defs/oneOf，字段约束沿途保持。
    assert!(tool["function"]["parameters"]["$defs"].is_object());
    let arguments = if deny {
        "{\"flag\":\"blocked\"}"
    } else {
        "{\"flag\":\"remove\"}"
    };
    respond(
        &mut socket,
        json!({"choices": [{
            "delta": {"tool_calls": [{"index": 0, "id": "real-mcp",
                "function": {"name": name, "arguments": arguments}}]},
            "finish_reason": "tool_calls"
        }]}),
    )
    .await;
    drop(socket);
    let (mut socket, _) = listener.accept().await.unwrap();
    let body = request(&mut socket).await;
    let tool = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap();
    let text = tool["content"].as_str().unwrap();
    if deny {
        assert!(!text.contains("精确结果"));
    } else {
        assert!(text.contains("精确结果😀"));
    }
    // 从实际发布的完成协议找到wire名称，避免依赖工具目录顺序。
    let completion: Vec<_> = body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| {
            let schema = &tool["function"]["parameters"];
            schema["required"] == json!(["summary"])
                && schema["properties"].as_object().is_some_and(|fields| {
                    fields.len() == 1
                        && fields["summary"]["type"] == "string"
                        && fields["summary"]["maxLength"] == 8192
                })
        })
        .collect();
    assert_eq!(completion.len(), 1, "完成工具必须唯一且保持公开Schema");
    let completion_name = completion[0]["function"]["name"]
        .as_str()
        .expect("实际完成工具必须带wire名称");
    let arguments = json!({"summary": "本地模型续写完成"}).to_string();
    respond(
        &mut socket,
        json!({"choices": [{
            "delta": {
                "content": "本地模型续写完成",
                "tool_calls": [{
                    "index": 0,
                    "id": "real-mcp-complete",
                    "function": {
                        "name": completion_name,
                        "arguments": arguments
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }]}),
    )
    .await;
}

async fn run(deny: bool) {
    let root = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let groups = vec![capability::Definition {
        name: "user.remote".into(),
        description: "用户选择的外部工具组".into(),
        members: vec![capability::Member::Capability("mcp.fixture".into())],
    }];
    let external = vec!["mcp.fixture".into()];
    let directory =
        capability::Directory::with_external(&groups, &external).unwrap();
    capability::service::install(&app, directory.clone())
        .await
        .unwrap();
    network_audit::ensure(&app).await.unwrap();
    let tools = Tools::in_application(app.clone()).with_capabilities(directory);
    let bridge = Rc::new(Bridge::new(
        tools.clone(),
        AttachmentStore::new(root.path().join("attachments")),
    ));
    bridge.install_audit(app.clone());
    app.install::<McpService>(McpServiceInputs {
        bridge: bridge.clone(),
        settings: Default::default(),
    })
    .await
    .unwrap();
    bridge
        .connect(
            "fixture".into(),
            &StdioSettings {
                command: "python3".into(),
                args: vec![
                    "-B".into(),
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/fixtures/server.py")
                        .display()
                        .to_string(),
                    root.path().join("cancelled").display().to_string(),
                ],
                directory: root.path().into(),
                environment: BTreeMap::new(),
                lifecycle: Lifecycle::Initialize,
                startup_ms: 3000,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let specs = bridge.approve("fixture").unwrap();
    bridge.ready().await.unwrap();
    bridge.publish_group("fixture").await.unwrap();
    let candidate = capability::service::snapshot(&app)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.definition.name == "mcp.fixture")
        .unwrap();
    assert!(!candidate.approved);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model_server = tokio::task::spawn_local(model(listener, deny));
    components::adapter::install_builtin(&app).await.unwrap();
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local", "adapter": "openai-chat-completions",
        "endpoint": format!("http://{address}/v1"),
        "models": [{"name": "test", "model": "fixture",
            "context_length": 16000, "max_output_tokens": 1024}]
    }))
    .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let mut config = AgentSettings::demo();
    config.providers = vec![provider];
    config.capabilities = groups;
    config.external_capabilities = external;
    config.roles[0].tools.clear();
    config.roles[0].capabilities = vec!["user.remote".into()];
    let client = start_in_application(
        app.clone(),
        config,
        models,
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    // 初始候选没有批准，可信命令返回时已经等到原Journal检查点确认。
    client.snapshot().await.unwrap();
    let revision = capability::service::snapshot(&app)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.definition.name == "mcp.fixture")
        .unwrap()
        .revision;
    client
        .command(Command::ApproveCapability {
            name: "mcp.fixture".into(),
            revision,
        })
        .await
        .unwrap();
    assert!(
        capability::service::snapshot(&app)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.definition.name == "mcp.fixture"
                && entry.approved)
    );
    let agent = client
        .command(Command::CreateAgent {
            name: "MCP用户".into(),
            role: "implementer".into(),
            model: "local/test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    client
        .command(Command::SetYolo {
            scope: ApprovalScope::Workspace,
            enabled: true,
        })
        .await
        .unwrap();
    if deny {
        client
            .command(Command::ReplacePermissions {
                scope: ApprovalScope::Agent(agent),
                rules: vec![Rule {
                    id: "deny-field".into(),
                    tool: specs[0].name.clone(),
                    effect: Effect::ConditionalDeny,
                    condition: Some(Condition::All(vec![Field {
                        path: vec!["arguments".into(), "flag".into()],
                        normalize_path: false,
                        test: FieldTest::Eq(Scalar::String("blocked".into())),
                    }])),
                }],
            })
            .await
            .unwrap();
    }
    let task = client
        .command(Command::CreateTask {
            title: "调用真实MCP".into(),
            acceptance: "续写并核对权限".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    let state = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if state.tasks[&task].state == TaskState::AwaitingReview {
                break state;
            }
            if state.tasks[&task].state == TaskState::Failed {
                panic!("MCP闭环失败：{:?}", state.tasks[&task].error);
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(root.path().join("cancelled.calls").exists(), !deny);
    if deny {
        assert!(state.approval.audit.iter().any(|entry| entry.agent == agent
            && entry.source == "agent"
            && entry.decision == "deny"));
        assert!(tools.available(&specs[0]));
    } else {
        tokio::time::timeout(Duration::from_secs(3), async {
            while tools.available(&specs[0]) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!tools.available(&specs[0]));
        assert!(
            capability::service::snapshot(&app)
                .await
                .unwrap()
                .iter()
                .any(|entry| entry.definition.name == "mcp.fixture"
                    && !entry.approved)
        );
    }
    model_server.await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
#[tokio::test]
async fn real_local_model_consumes_mcp_result_and_continues() {
    tokio::task::LocalSet::new().run_until(run(false)).await;
}
#[tokio::test]
async fn real_local_model_field_deny_prevents_remote_effect_even_with_yolo() {
    tokio::task::LocalSet::new().run_until(run(true)).await;
}
