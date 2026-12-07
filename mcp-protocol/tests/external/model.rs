//! 本地模型通过唯一 Actor、Journal 和权限链调用晚加载 MCP 工具。
use magumu_mcp_protocol::service::ManagementClient;
use magumu_run_controller::{permission::*, *};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub fn groups() -> Vec<capability::Definition> {
    vec![capability::Definition {
        name: "user.remote".into(),
        description: "用户选择的外部工具组".into(),
        members: vec![capability::Member::Capability("mcp.model".into())],
    }]
}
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
    socket
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\
        Content-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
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
        .expect("模型目录应包含可信命令批准的MCP工具");
    assert!(tool["function"]["parameters"]["$defs"].is_object());
    let name = tool["function"]["name"].as_str().unwrap();
    let arguments = if deny {
        "{\"flag\":\"blocked\"}"
    } else {
        "{\"flag\":\"remove\"}"
    };
    respond(
        &mut socket,
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "real-mcp",
                        "function": {
                            "name": name,
                            "arguments": arguments
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }),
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
    assert_eq!(text.contains("精确结果😀"), !deny);
    respond(
        &mut socket,
        json!({
            "choices": [{
                "delta": {"content": "本地模型续写完成"},
                "finish_reason": "stop"
            }]
        }),
    )
    .await;
    drop(socket);
    complete_task(&listener, deny, name).await;
}
/// 正文续写后核验真实 Task 提醒与目录，再单独提交完成能力。
async fn complete_task(listener: &TcpListener, deny: bool, mcp_name: &str) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let body = request(&mut socket).await;
    let messages = body["messages"].as_array().unwrap();
    // 主请求允许附加运行态消息；完成协议仍须位于正文续写之后。
    let gates: Vec<_> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message["role"] == "user"
                && message["content"].as_str().is_some_and(|text| {
                    text.contains("当前显式 Task ")
                        && text.contains("尚未提交退出协议")
                        && text.contains("完成后单独调用 task_complete")
                        && text.contains("单独调用 task_stop")
                        && text.contains("自然语言声明仅为正文")
                })
        })
        .collect();
    assert_eq!(
        gates.len(),
        1,
        "第三次请求须保留唯一Task完成提示；消息角色：{:?}",
        messages
            .iter()
            .map(|message| &message["role"])
            .collect::<Vec<_>>()
    );
    let prose: Vec<_> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message["role"] == "assistant"
                && message["content"] == "本地模型续写完成"
        })
        .collect();
    assert_eq!(prose.len(), 1, "自然正文只写入一次");
    assert!(prose[0].0 < gates[0].0);
    let prose = prose[0].1;
    assert!(prose.get("tool_calls").is_none_or(|calls| {
        calls.is_null() || calls.as_array().is_some_and(Vec::is_empty)
    }));
    assert_eq!(messages.iter().filter(|m| m["role"] == "tool").count(), 1);
    let tools = body["tools"].as_array().unwrap();
    let wire = format!(
        "t_{}",
        "task_complete"
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let completion = tools
        .iter()
        .find(|tool| tool["function"]["name"] == wire)
        .expect("显式Task目录必须提供真实task_complete工具");
    let stop_wire = format!(
        "t_{}",
        "task_stop"
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let stop = tools
        .iter()
        .find(|tool| tool["function"]["name"] == stop_wire)
        .expect("显式Task目录必须提供独立task_stop工具");
    assert_eq!(tools.len(), 2 + usize::from(deny));
    assert_eq!(
        stop["function"]["parameters"],
        json!({
            "type": "object",
            "properties": {
                "blocked": {"type": "boolean"},
                "reason": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 8192
                },
                "evidence": {"type": "string", "maxLength": 8192}
            },
            "required": ["blocked", "reason", "evidence"],
            "additionalProperties": false
        })
    );
    assert_eq!(
        tools
            .iter()
            .filter(|tool| {
                tool["function"]["name"].as_str() == Some(mcp_name)
            })
            .count(),
        usize::from(deny)
    );
    assert_eq!(
        completion["function"]["parameters"],
        json!({
            "type": "object",
            "properties": {
                "summary": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 8192
                }
            },
            "required": ["summary"],
            "additionalProperties": false
        })
    );
    respond(
        &mut socket,
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "complete-mcp-task",
                        "function": {
                            "name": completion["function"]["name"],
                            "arguments": json!({
                                "summary": "本地模型续写完成"
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }),
    )
    .await;
}
pub async fn exercise(
    app: &Application,
    tools: &Tools,
    mcp: &ManagementClient,
    root: &Path,
    deny: bool,
) {
    exercise_with_setup(app, tools, mcp, root, deny, |_| async {}).await;
}
/// 在同一个真实 Actor 就绪后装配可信命令，再继续模型工具循环。
pub async fn exercise_with_setup<F, Fut>(
    app: &Application,
    tools: &Tools,
    mcp: &ManagementClient,
    root: &Path,
    deny: bool,
    setup: F,
) where
    F: FnOnce(Client) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    mcp.open("model".into()).await.unwrap().unwrap();
    let specs = mcp.approve("model".into()).await.unwrap().unwrap();
    mcp.group("model".into()).await.unwrap().unwrap();
    let candidate = capability::service::snapshot(app)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.definition.name == "mcp.model")
        .unwrap();
    assert!(!candidate.approved);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(model(listener, deny));
    components::adapter::install_builtin(app).await.unwrap();
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local",
        "adapter": "openai-chat-completions",
        "endpoint": format!("http://{address}/v1"),
        "models": [{
            "name": "test",
            "model": "fixture",
            "context_length": 16000,
            "max_output_tokens": 1024
        }]
    }))
    .unwrap();
    let models =
        components::providers::install(app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let mut config = AgentSettings::demo();
    config.providers = vec![provider];
    config.capabilities = groups();
    config.external_capabilities = vec!["mcp.model".into()];
    config.roles[0].tools.clear();
    config.roles[0].capabilities = vec!["user.remote".into()];
    let StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        app.clone(),
        config,
        models,
        tools.clone(),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    client.snapshot().await.unwrap();
    setup(client.clone()).await;
    client
        .command(Command::ApproveCapability {
            name: "mcp.model".into(),
            revision: candidate.revision,
        })
        .await
        .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "MCP用户".into(),
            role: "implementer".into(),
            model: "local/test".into(),
            workspace: root.into(),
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
            assert_ne!(
                state.tasks[&task].state,
                TaskState::Failed,
                "MCP闭环失败: {:?}",
                state.tasks[&task].error
            );
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(root.join("model.calls").exists(), !deny);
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
        assert!(
            capability::service::snapshot(app)
                .await
                .unwrap()
                .iter()
                .any(|entry| entry.definition.name == "mcp.model"
                    && !entry.approved)
        );
    }
    server.await.unwrap();
    client.shutdown().await.unwrap();
    mcp.close("model".into()).await.unwrap().unwrap();
}
