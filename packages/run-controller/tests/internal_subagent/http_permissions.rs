//! 真实 Responses HTTP 子域：祖先确认、YOLO 和锁后撤权。
use super::permissions::tool_provider;
use super::*;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut block = [0; 8192];
        let size = socket.read(&mut block).await.unwrap();
        assert!(size > 0);
        bytes.extend_from_slice(&block[..size]);
        assert!(bytes.len() < 2_097_152);
        let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") else {
            continue;
        };
        let length = String::from_utf8_lossy(&bytes[..end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse::<usize>().ok())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}

fn call(tool: &str, arguments: Value) -> Value {
    let name = tool
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    json!({
        "type": "function_call",
        "id": "fc_call",
        "call_id": tool,
        "name": format!("t_{name}"),
        "arguments": arguments.to_string(),
        "status": "completed",
    })
}

async fn respond(socket: &mut TcpStream, output: Value) {
    let event = json!({
        "type": "response.completed",
        "response": {"status": "completed", "output": [output]},
    });
    let body = format!("data: {event}\r\n\r\n");
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len(),
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}

/// 在叶域准备写调用前暂停，允许精确改变实时父角色。
async fn serve(
    listener: TcpListener,
    nested: bool,
    ready: Rc<tokio::sync::Notify>,
    release: Rc<tokio::sync::Notify>,
    received: Rc<RefCell<Vec<Value>>>,
) -> Vec<Value> {
    let mut requests = vec![];
    let total = if nested { 6 } else { 4 };
    for _ in 0..total {
        let (mut socket, _) = listener.accept().await.unwrap();
        let payload = request(&mut socket).await;
        received.borrow_mut().push(payload.clone());
        let model = payload["model"].as_str().unwrap();
        let first = !requests.iter().any(|v: &Value| v["model"] == model);
        let output = if first && model == "leaf" {
            ready.notify_one();
            release.notified().await;
            call(
                "fs.patch",
                json!({
                    "path": "file",
                    "expected": "before",
                    "replacement": "after",
                }),
            )
        } else if first {
            let child = if nested && model == "root" {
                "middle"
            } else {
                "leaf"
            };
            let tools = if child == "middle" {
                vec!["subagent", "fs.patch"]
            } else {
                vec!["fs.patch"]
            };
            call(
                "subagent",
                json!({
                    "role": "writer",
                    "model": format!("local/{child}"),
                    "tools": tools,
                    "prompt": "isolated write",
                }),
            )
        } else {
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
            })
        };
        requests.push(payload);
        respond(&mut socket, output).await;
    }
    requests
}

async fn answer(client: &Client, id: Id) {
    client
        .command(Command::Answer {
            interaction: id,
            answer: "allow".into(),
        })
        .await
        .unwrap();
}

fn parent_rule(conditional: bool) -> permission::Rule {
    serde_json::from_value(json!({
        "id": "ancestor-deny",
        "tool": "fs.patch",
        "effect": if conditional { "conditional_deny" } else { "deny" },
        "condition": if conditional { json!({
            "kind": "all",
            "fields": [{
                "path": ["arguments", "replacement"],
                "test": {"op": "eq", "value": {
                    "type": "string", "value": "after",
                }},
            }],
        }) } else { Value::Null },
    }))
    .unwrap()
}

#[tokio::test]
async fn ancestor_confirmations_and_yolo_are_intersected_over_real_http() {
    for mode in [
        "ask",
        "nested",
        "ceiling",
        "live-role",
        "yolo",
        "parent-off",
        "deny",
        "condition",
        "role-deny",
        "role-condition",
        "ceiling-rule",
        "live-role-deny",
        "waiting-role-deny",
        "child-role-deny",
    ] {
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(Duration::from_secs(30), scenario(mode))
                    .await
                    .unwrap();
            })
            .await;
    }
}

async fn scenario(mode: &str) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, "before").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        format!("http://{}/v1/responses", listener.local_addr().unwrap());
    let ready = Rc::new(tokio::sync::Notify::new());
    let release = Rc::new(tokio::sync::Notify::new());
    let nested = mode == "nested";
    // 与服务端共享已接受请求，父Run超时可直接核对HTTP进度。
    let received = Rc::new(RefCell::new(Vec::new()));
    let server = tokio::task::spawn_local(serve(
        listener,
        nested,
        ready.clone(),
        release.clone(),
        received.clone(),
    ));
    let app = Application::new();
    app.start().await.unwrap();
    tool_provider::install(&app, root.path()).await;
    let store = AttachmentStore::new(root.path().join("attachments"));
    components::adapter::install_builtin_with_attachments(&app, store.clone())
        .await
        .unwrap();
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local",
        "adapter": "openai-responses",
        "endpoint": endpoint,
        "models": (["root", "middle", "leaf"].map(|name| json!({
            "name": name,
            "model": name,
            "context_length": 128000,
            "max_output_tokens": 1024,
        }))),
    }))
    .unwrap();
    let models =
        components::providers::install(&app, std::slice::from_ref(&provider))
            .await
            .unwrap();
    let mut config = temp_workspace_config();
    config.providers = vec![provider];
    if mode == "live-role" {
        config.roles[0].confirm_write = false;
    }
    let mut role = config.roles[0].clone();
    role.name = "writer".into();
    role.confirm_write = false;
    if mode == "child-role-deny" {
        role.permissions = vec![parent_rule(true)];
    }
    if matches!(mode, "role-deny" | "role-condition" | "ceiling-rule") {
        config.roles[0].permissions =
            vec![parent_rule(mode == "role-condition")];
    }
    config.roles.push(role);
    let tools = Tools::in_application(app.clone());
    let _registrations = tools.builtins_with_attachments(store).unwrap();
    let client = start_in_application(
        app.clone(),
        config,
        models,
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    client.snapshot().await.unwrap();
    let held = if mode.starts_with("lock-") {
        Some(hold_workspace(&app, root.path().into()).await)
    } else {
        None
    };
    let agent = client
        .command(Command::CreateAgent {
            name: "root".into(),
            role: "implementer".into(),
            model: "local/root".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let auto = matches!(
        mode,
        "yolo"
            | "parent-off"
            | "deny"
            | "condition"
            | "role-deny"
            | "role-condition"
            | "ceiling-rule"
            | "live-role-deny"
            | "child-role-deny"
    ) || mode.starts_with("lock-");
    if auto {
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Workspace,
                enabled: true,
            })
            .await
            .unwrap();
    }
    if mode == "parent-off" {
        client
            .command(Command::SetYolo {
                scope: ApprovalScope::Agent(agent),
                enabled: false,
            })
            .await
            .unwrap();
    }
    if matches!(mode, "deny" | "condition") {
        client
            .command(Command::ReplacePermissions {
                scope: ApprovalScope::Agent(agent),
                rules: vec![parent_rule(mode == "condition")],
            })
            .await
            .unwrap();
    }
    let task = client
        .command(Command::SendMessage {
            agent,
            text: mode.into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    // 每一层创建都显式批准；创建确认与叶域写确认相互独立。
    if !auto || mode == "parent-off" {
        for count in 0..if nested { 2 } else { 1 } {
            let state = super::permissions::wait_for(&client, |s| {
                s.interactions
                    .values()
                    .filter(|i| i.answer.is_none())
                    .count()
                    == 1
                    && s.subagents.len() == count
            })
            .await;
            let pending = state
                .interactions
                .values()
                .find(|i| i.answer.is_none())
                .unwrap();
            answer(&client, pending.id).await;
        }
    }
    ready.notified().await;
    if matches!(mode, "ceiling-rule" | "live-role-deny") {
        let mut role =
            client.snapshot().await.unwrap().roles["implementer"].clone();
        role.permissions = if mode == "ceiling-rule" {
            vec![]
        } else {
            vec![parent_rule(true)]
        };
        client.command(Command::UpdateRole(role)).await.unwrap();
    }
    if matches!(mode, "ceiling" | "live-role") {
        let mut role =
            client.snapshot().await.unwrap().roles["implementer"].clone();
        role.confirm_write = mode == "live-role";
        client.command(Command::UpdateRole(role)).await.unwrap();
    }
    release.notify_one();
    if let Some((held, workspace)) = held {
        let state = super::permissions::wait_for(&client, |s| {
            s.tools
                .iter()
                .any(|t| t.name == "fs.patch" && t.approval.is_some())
        })
        .await;
        let run = state
            .tools
            .iter()
            .find(|t| t.name == "fs.patch" && t.approval.is_some())
            .unwrap()
            .run;
        wait_for_workspace_acquire(&app, workspace, run, mode).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before");
        let command = match mode {
            "lock-deny" => Command::ReplacePermissions {
                scope: ApprovalScope::Agent(agent),
                rules: vec![parent_rule(false)],
            },
            "lock-role" => {
                let mut role =
                    client.snapshot().await.unwrap().roles["implementer"]
                        .clone();
                role.write = false;
                Command::UpdateRole(role)
            }
            "lock-role-rule" => {
                let mut role =
                    client.snapshot().await.unwrap().roles["implementer"]
                        .clone();
                role.permissions = vec![parent_rule(true)];
                Command::UpdateRole(role)
            }
            _ => Command::SetYolo {
                scope: ApprovalScope::Agent(agent),
                enabled: false,
            },
        };
        client.command(command).await.unwrap();
        held.close().await.unwrap();
    }
    let asks = matches!(
        mode,
        "ask"
            | "nested"
            | "ceiling"
            | "live-role"
            | "parent-off"
            | "waiting-role-deny"
    );
    if asks {
        let state = super::permissions::wait_for(&client, |s| {
            s.interactions.values().any(|i| i.answer.is_none())
                || s.agents[&agent].current.is_none()
        })
        .await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before", "{mode}");
        let pending = state
            .interactions
            .values()
            .find(|i| i.answer.is_none())
            .expect(mode);
        assert_eq!(state.subagents.len(), if nested { 2 } else { 1 });
        if mode == "waiting-role-deny" {
            let revision = state.approval.revision;
            let mut role = state.roles["implementer"].clone();
            role.permissions = vec![parent_rule(true)];
            client.command(Command::UpdateRole(role)).await.unwrap();
            let state = client.snapshot().await.unwrap();
            assert!(state.approval.revision > revision);
            assert_eq!(
                state.interactions[&pending.id].answer.as_deref(),
                Some("deny")
            );
        } else if mode == "parent-off" {
            // 实时父级 YOLO 恢复可唤醒等待；子域工作区 YOLO 无法越过父 off。
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Agent(agent),
                    enabled: true,
                })
                .await
                .unwrap();
        } else {
            answer(&client, pending.id).await;
        }
    }
    // HTTP观测与完整typed末态共用原有10秒等待门限。
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let state = client.snapshot().await.unwrap();
            if state.agents[&agent].current.is_none() {
                break state;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    let state = match finished {
        Ok(state) => state,
        Err(error) => {
            let state = client.snapshot().await.unwrap();
            panic!(
                "{mode}父域等待超时：{error}；HTTP={}；\
                 server_finished={}；snapshot={state:#?}；requests={:#?}",
                received.borrow().len(),
                server.is_finished(),
                received.borrow(),
            );
        }
    };
    assert_eq!(
        state.turns[&task].execution.state,
        TaskState::Completed,
        "{mode}"
    );
    let denied = matches!(
        mode,
        "deny"
            | "condition"
            | "role-deny"
            | "role-condition"
            | "ceiling-rule"
            | "live-role-deny"
            | "waiting-role-deny"
            | "child-role-deny"
    ) || mode.starts_with("lock-");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        if denied { "before" } else { "after" },
        "{mode}"
    );
    let requests = server.await.unwrap();
    let first_leaf = requests
        .iter()
        .find(|value| value["model"] == "leaf")
        .unwrap();
    let selected = call("fs.patch", json!({}))["name"].clone();
    assert!(
        first_leaf["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == selected)
    );
    let leaf = requests
        .iter()
        .rev()
        .find(|v| v["model"] == "leaf")
        .unwrap();
    let output = leaf["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["type"] == "function_call_output")
        .unwrap();
    let result: Value =
        serde_json::from_str(output["output"].as_str().unwrap()).unwrap();
    assert_eq!(result["ok"], !denied, "{mode}: {result}");
    if denied {
        let kind = match mode {
            "lock-role" => "HardBoundary",
            "lock-yolo" => "Stale",
            _ => "FieldRule",
        };
        assert!(
            output["output"].as_str().unwrap().contains(kind),
            "{result}"
        );
    }
    assert!(state.subagents.values().all(|d| d.drained));
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[tokio::test]
async fn ancestor_revocation_after_workspace_lock_wait_over_real_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in
                ["lock-yolo", "lock-deny", "lock-role", "lock-role-rule"]
            {
                scenario(mode).await;
            }
        })
        .await;
}

async fn wait_for_workspace_acquire(
    app: &Application,
    workspace: composition_core::BindingId,
    run: Id,
    mode: &str,
) {
    let caller = format!("tool.call:{run}");
    let is_in_flight = |fiber: &composition_core::Status, expected: &str| {
        fiber.blockers.iter().any(|blocker| {
            matches!(blocker, composition_core::Blocker::InFlight { effect }
                if effect == expected)
        })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = app.status().await.unwrap();
            let provider = status.get(workspace.fiber).unwrap();
            // 仅此叶工具会调用工作区服务；测试 Scope 仍持有同一根的锁回执。
            if provider.epoch == workspace.epoch
                && is_in_flight(provider, "exported callable")
                && status.fibers.iter().any(|fiber| {
                    fiber.name == caller
                        && is_in_flight(fiber, "compat endpoint")
                })
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{mode}: leaf did not reach workspace acquire"));
}

/// 用真实 workspace 组件持有锁回执，直到测试显式关闭 Scope。
async fn hold_workspace(
    app: &Application,
    root: std::path::PathBuf,
) -> (composition_host::Scope, composition_core::BindingId) {
    use composition_compat::{
        Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire,
    };
    let scope = app
        .scope(
            "test.ancestor-lock",
            vec![components::workspace::INTERFACE.into()],
        )
        .await
        .unwrap();
    let lock = scope
        .require(components::workspace::INTERFACE)
        .await
        .unwrap();
    let release = CancellationToken::new();
    let stop = release.clone();
    let control = Object::export(
        &app.executor(),
        scope.context(),
        Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "cancellation".into(),
                major: 1,
            },
            types: Default::default(),
            methods: BTreeMap::from([(
                "wait".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        },
        move |_, _, _| {
            let stop = stop.clone();
            Box::pin(async move {
                stop.cancelled().await;
                Ok(Effect::read(Wire::Null))
            })
        },
    )
    .unwrap();
    let output = scope
        .call(
            &lock,
            "acquire",
            vec![
                protocol::PathValue::from(root).into_value().unwrap(),
                Wire::Object(control),
            ],
        )
        .await
        .unwrap();
    <Result<()> as ComponentValue>::from_value(output)
        .unwrap()
        .unwrap();
    release.cancel();
    (scope, lock.owner_identity())
}
