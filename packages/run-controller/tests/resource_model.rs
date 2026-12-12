//! 本地回环模型真实申请、跨阈提醒、人工扩容、清理与释放。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, num::NonZeroU64, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct Files {
    clean: bool,
}
impl Tool for Files {
    fn execute(
        &self,
        ctx: ToolContext,
        _: Value,
    ) -> LocalFuture<Result<Value>> {
        let clean = self.clean;
        Box::pin(async move {
            if clean {
                tokio::fs::remove_file(ctx.workspace.join("resource-payload"))
                    .await?;
            } else {
                tokio::fs::write(
                    ctx.workspace.join("resource-payload"),
                    vec![0_u8; 16384],
                )
                .await?;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(json!({"complete": true}))
        })
    }
}
async fn request(socket: &mut TcpStream) -> Value {
    let mut bytes = vec![];
    let mut chunk = [0_u8; 4096];
    loop {
        let count = socket.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
        let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..end]);
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}
async fn reply(socket: &mut TcpStream, step: usize) {
    let call = match step {
        0 => Some(("resource.request", json!({"disk_bytes": 4096}))),
        1 => Some(("test.grow", json!({}))),
        2 => Some(("resource.extend", json!({"disk_bytes": 32768}))),
        3 => Some(("test.clean", json!({}))),
        4 => Some(("resource.status", json!({}))),
        5 => Some(("resource.release", json!({}))),
        _ => None,
    };
    let has_call = call.is_some();
    let delta = if let Some((name, arguments)) = call {
        json!({"tool_calls": [{"index": 0, "id": format!("resource-{step}"),
            "type": "function", "function": {"name": name,
                "arguments": arguments.to_string()}}]})
    } else {
        json!({"content": "资源测试完成"})
    };
    let event = json!({"choices": [{"delta": delta}]});
    let end = json!({"choices": [{"delta": {}, "finish_reason":
        if has_call { "tool_calls" } else { "stop" }}]});
    let body = format!("data: {event}\n\ndata: {end}\n\ndata: [DONE]\n\n");
    let response = format!(
        concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: text/event-stream\r\n",
            "Content-Length: {}\r\n",
            "Connection: close\r\n\r\n{}"
        ),
        body.len(),
        body
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
#[tokio::test(flavor = "current_thread")]
async fn loopback_model_observes_resource_data_without_system_mutation() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}
async fn scenario() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let journal_path = state.path().join("resources.jsonl");
    let (journal, recovered) = Journal::open(&journal_path).unwrap();
    // 服务端进度独立保留，超时仍可读取已接受的真实请求。
    let requests = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = requests.clone();
    let checkpoints = Rc::new(std::cell::RefCell::new(Vec::new()));
    let observed = checkpoints.clone();
    let disk_path = journal_path.clone();
    let server = tokio::task::spawn_local(async move {
        let mut bodies = vec![];
        for step in 0..7 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let body = request(&mut socket).await;
            // 后续请求已获准入，此时读取前一轮真实持久化资源事实。
            observed
                .borrow_mut()
                .push(Journal::read_latest(&disk_path).unwrap());
            received.borrow_mut().push(body.clone());
            bodies.push(body);
            reply(&mut socket, step).await;
        }
        bodies
    });
    let application = Application::new();
    let tools = Tools::in_application(application.clone());
    let mut registrations = vec![];
    for (name, clean) in [("test.grow", false), ("test.clean", true)] {
        registrations.push(
            tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: name.into(),
                        description: "测试资源文件变化".into(),
                        input: json!({
                            "type": "object",
                            "additionalProperties": false,
                        }),
                        output: json!({"type": "object"}),
                        permission: Permission::Write,
                        generation: 0,
                        parallel: false,
                    },
                    Files { clean },
                )
                .unwrap(),
        );
    }
    let mut config = AgentSettings::demo();
    // 固定足够的对话预算，七轮HTTP只验证资源流程，摘要另有专门回归。
    config.context_limit = 131072;
    let role = &mut config.roles[0];
    role.tools
        .extend(["test.grow", "test.clean"].map(String::from));
    role.confirm_write = false;
    role.manage = true;
    config.resources.task_disk_bytes = NonZeroU64::new(4096).unwrap();
    config.resources.filesystem_floor_bytes = NonZeroU64::new(1).unwrap();
    config.resources.scan_interval_ms = NonZeroU64::new(100).unwrap();
    let model = Rc::new(
        HttpModel::new(&HttpModelSettings {
            name: "local".into(),
            endpoint: format!("http://{address}/test"),
            model: "test".into(),
            api_key_env: None,
            api_key: None,
            timeouts: Default::default(),
        })
        .unwrap(),
    ) as Rc<dyn Model>;
    let client = start_in_application(
        application.clone(),
        config,
        BTreeMap::from([("test".into(), model)]),
        tools,
        journal,
        recovered,
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: "resource".into(),
            role: "implementer".into(),
            model: "test".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "resource loopback".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            assert_ne!(
                snapshot.turns[&turn].execution.state,
                TaskState::Failed,
                "资源闭环失败：{:?}；通知：{:?}",
                snapshot.turns[&turn].execution.error,
                snapshot.notices
            );
            for interaction in snapshot.interactions.values() {
                if interaction.answer.is_none() && !interaction.expired {
                    client
                        .command(Command::Answer {
                            interaction: interaction.id,
                            answer: "allow".into(),
                        })
                        .await
                        .unwrap();
                }
            }
            if snapshot.turns[&turn].execution.state == TaskState::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if let Err(error) = finished {
        let snapshot = client.snapshot().await.unwrap();
        panic!(
            "资源闭环超时：{error}；HTTP={}；server_finished={}；\
             snapshot={snapshot:#?}；requests={:#?}",
            requests.borrow().len(),
            server.is_finished(),
            requests.borrow(),
        );
    }
    let bodies = server.await.unwrap();
    assert_eq!(bodies.len(), 7);
    let system = &bodies[0]["messages"][0];
    for body in &bodies {
        assert_eq!(&body["messages"][0], system);
    }
    let alert = bodies[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["role"] == "user"
                && m["content"].as_str().is_some_and(|s| {
                    s.contains("资源观测数据") && s.contains("达到资源")
                })
        })
        .count();
    assert_eq!(alert, 1);
    assert!(!root.path().join("resource-payload").exists());
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    let durable = Journal::read_latest(&journal_path).unwrap();
    assert_eq!(durable.resources.len(), 1);
    let status = durable.resources.values().next().unwrap();
    assert!(status.released);
    assert_eq!(status.reserved_disk_bytes, 0);
    let (_journal, recovered) = Journal::open(&journal_path).unwrap();
    assert_eq!(recovered.resources.len(), 1);
    let status = recovered.resources.values().next().unwrap();
    assert!(status.released);
    assert_eq!(status.reserved_disk_bytes, 0);
    assert!(checkpoints.borrow().iter().any(|checkpoint| {
        serde_json::to_value(checkpoint)
            .unwrap()
            .to_string()
            .contains("32768")
    }));
    drop(registrations);
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
