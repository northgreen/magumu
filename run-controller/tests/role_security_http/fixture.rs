//! 审查固定事故：模型交接保存拒绝，角色刷新匹配错误关闭待批准调用。
use magumu_run_controller::*;
use magumu_tools_provider::FileFailure;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = vec![];
    loop {
        let mut block = [0; 8192];
        let count = socket.read(&mut block).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&block[..count]);
        assert!(bytes.len() < 2_097_152);
        let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") else {
            continue;
        };
        let length: usize = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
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

fn call(tool: &str, arguments: Value) -> Value {
    let name = tool.bytes().map(|v| format!("{v:02x}")).collect::<String>();
    json!({
        "type": "function_call",
        "id": "fc_security",
        "call_id": tool,
        "name": format!("t_{name}"),
        "arguments": arguments.to_string(),
        "status": "completed",
    })
}

async fn serve(
    listener: TcpListener,
    flow: &'static str,
    target: Id,
    observed: Rc<RefCell<Vec<Value>>>,
    stop: CancellationToken,
) {
    let mut counts = BTreeMap::<String, usize>::new();
    loop {
        let (mut socket, _) = tokio::select! {
            result = listener.accept() => result.unwrap(),
            _ = stop.cancelled() => return,
        };
        let request = read_request(&mut socket).await;
        let model = request["model"].as_str().unwrap().to_owned();
        let count = counts.entry(model.clone()).or_default();
        let output = if *count == 0 && model == "source" && flow == "handoff" {
            vec![call("agent.handoff", json!({"agent": target}))]
        } else if *count == 0 && flow == "handoff" {
            vec![call("fs.read", json!({"path": "secret"}))]
        } else if *count == 0 {
            vec![call(
                "process.exec",
                json!({
                    "program": "/bin/sh",
                    "args": ["-c", "printf effect > sentinel"],
                }),
            )]
        } else {
            vec![
                json!({
                    "type": "message",
                    "id": "done",
                    "role": "assistant",
                    "status": "completed",
                    "content": [{
                        "type": "output_text",
                        "text": "done",
                        "annotations": [],
                    }],
                }),
                call("task_complete", json!({"summary": "done"})),
            ]
        };
        *count += 1;
        observed.borrow_mut().push(request);
        let event = json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": output,
            },
        });
        let body = format!("data: {event}\r\n\r\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }
}

async fn wait(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if predicate(&state) {
                return state;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

pub(super) async fn scenario(flow: &'static str) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("secret"), "private-handoff-evidence")
        .unwrap();
    std::fs::write(root.path().join("sentinel"), "before").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin(&app).await.unwrap();
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local",
        "adapter": "openai-responses",
        "endpoint": endpoint,
        "models": (["source", "target"].map(|model| json!({
            "name": model,
            "model": model,
            "context_length": 128000,
            "max_output_tokens": 1024,
        }))),
    }))
    .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let mut config = AgentSettings::demo();
    config.providers = vec![provider];
    config.roles[0].tools = vec![
        "fs.read".into(),
        "agent.handoff".into(),
        "process.exec".into(),
    ];
    let mut other = config.roles[0].clone();
    other.name = "other".into();
    config.roles.push(other);
    if flow == "handoff" {
        config.roles[0].permissions = serde_json::from_value(json!([{
            "id": "source-deny-read",
            "tool": "fs.read",
            "effect": "deny",
        }]))
        .unwrap();
    }
    let tools = Tools::in_application(app.clone());
    let _registrations = tools.builtins().unwrap();
    let journal_path = root.path().join("role-security.jsonl");
    let (journal, initial) = Journal::open(&journal_path).unwrap();
    let client = start_in_application(
        app.clone(),
        config,
        models,
        tools,
        journal,
        initial,
    )
    .unwrap()
    .client;
    let source =
        create_agent(&client, root.path(), "implementer", "source").await;
    let target = create_agent(&client, root.path(), "other", "target").await;
    if flow == "handoff" {
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
    }
    let observed = Rc::new(RefCell::new(vec![]));
    let stop = CancellationToken::new();
    let server = tokio::task::spawn_local(serve(
        listener,
        flow,
        target,
        observed.clone(),
        stop.clone(),
    ));
    let task = client
        .command(Command::CreateTask {
            title: flow.into(),
            acceptance: "原授权域保持，失败副作用为零".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task,
            agent: source,
            revision: 0,
        })
        .await
        .unwrap();
    if flow == "refresh" {
        let before = wait(&client, |state| {
            state
                .interactions
                .values()
                .any(|interaction| interaction.answer.is_none())
        })
        .await;
        let mut role = before.roles["implementer"].clone();
        role.permissions = serde_json::from_value(json!([{
            "id": "normalize-program",
            "tool": "process.exec",
            "effect": "conditional_deny",
            "condition": {
                "kind": "all",
                "fields": [{
                    "path": ["arguments", "program"],
                    "normalize_path": true,
                    "test": {"op": "regex", "value": ".*"},
                }],
            },
        }]))
        .unwrap();
        let result = client.command(Command::UpdateRole(role.clone())).await;
        assert!(
            result.is_ok(),
            "validated role update must commit: {result:?}"
        );
        let after = client.snapshot().await.unwrap();
        assert_eq!(after.roles["implementer"], role);
        assert_eq!(after.approval.revision, before.approval.revision + 1);
    }
    let state = wait(&client, |state| {
        state.tasks[&task].state == TaskState::AwaitingReview
    })
    .await;
    let failed = state
        .tools
        .iter()
        .find(|tool| {
            tool.name
                == if flow == "handoff" {
                    "fs.read"
                } else {
                    "process.exec"
                }
        })
        .expect("real attempted tool invocation");
    assert!(
        failed.error.is_some(),
        "source restriction must survive {flow}: {failed:?}"
    );
    if flow == "handoff" {
        assert_eq!(state.tasks[&task].assigned, Some(target));
        assert!(matches!(&failed.error, Some(Error::PermissionRejected(_))));
        assert!(
            !observed.borrow().iter().any(|request| request["model"]
                == "target"
                && request.to_string().contains("private-handoff-evidence"))
        );
    }
    if flow == "refresh" {
        assert!(matches!(
            &failed.error,
            Some(Error::FileAccess {
                reason: FileFailure::OutsideWorkspace,
                ..
            })
        ));
        assert!(
            state
                .interactions
                .values()
                .all(|interaction| interaction.answer.is_some())
        );
    }
    assert_eq!(
        std::fs::read_to_string(root.path().join("sentinel")).unwrap(),
        "before"
    );
    client.shutdown().await.unwrap();
    stop.cancel();
    server.await.unwrap();
    // Journal 的存储 owner 由 Application 持有，根关闭后才释放文件锁。
    app.shutdown().await.unwrap();
    let (_, recovered) = Journal::open(&journal_path).unwrap();
    if flow == "handoff" {
        assert_eq!(
            recovered.tasks[&task].handoff_ceilings,
            state.tasks[&task].handoff_ceilings
        );
        assert_eq!(recovered.tasks[&task].handoff_ceilings.len(), 1);
        assert!(recovered.tasks[&task].ceiling.is_none());
    } else {
        assert_eq!(recovered.roles["implementer"], state.roles["implementer"]);
        assert!(
            recovered
                .interactions
                .values()
                .all(|interaction| interaction.answer.is_some())
        );
    }
}

async fn create_agent(
    client: &Client,
    root: &std::path::Path,
    role: &str,
    model: &str,
) -> Id {
    client
        .command(Command::CreateAgent {
            name: model.into(),
            role: role.into(),
            model: format!("local/{model}"),
            workspace: root.into(),
        })
        .await
        .unwrap()
}
