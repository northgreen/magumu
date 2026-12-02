//! 本地HTTP验收独立摘要路由、有限回退和原文持久化。
use magumu_agent::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut part = [0; 4096];
        let count = socket.read(&mut part).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&part[..count]);
        let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") else {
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

async fn response(socket: &mut tokio::net::TcpStream, status: u16) {
    let body = if status == 200 {
        let frame = json!({
            "choices": [{
                "delta": {"content": "ROUTED_RESULT"},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 90, "completion_tokens": 10}
        });
        format!("data: {frame}\n\ndata: [DONE]\n\n")
    } else {
        json!({"error": {"message": "SUMMARY_ORIGINAL_ERROR"}}).to_string()
    };
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status} result\r\n\
         Content-Type: text/event-stream\r\n\
         Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

fn seed(root: &std::path::Path, history: Vec<Message>) -> Snapshot {
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Default::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "reader".into(),
            role: "reviewer".into(),
            model: "p/foreground".into(),
            workspace: root.into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    snapshot.sessions.insert(
        2,
        Session {
            id: 2,
            messages: history,
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: Default::default(),
        },
    );
    snapshot
}

fn in_budget_history(config: &Config, root: &std::path::Path) -> Vec<Message> {
    let budget = config.context_limit - config.output_reserve - 512;
    let mut system = PromptInstructions::for_role(&config.roles[1]);
    let mut runtime =
        runtime_prompt::RuntimePrompt::at(std::time::SystemTime::now());
    runtime.workspace = root.display().to_string();
    runtime.provider = "p".into();
    runtime.model = Some("foreground".into());
    system.bind_runtime(runtime);
    let mut messages = vec![
        Message::text("system", system.assemble()),
        Message::text("user", "<session-history>\n\n</session-history>"),
        Message::text("user", HISTORY_SINCE_EMPTY),
        runtime_context_message(&system.render_runtime(
            "Agent reader role reviewer\nConversationTurn 3 lease 0\n\
             Current Run ID: 4\nIncoming messages:\n",
        )),
    ];
    messages.extend((0..7).map(|_| Message::text("assistant", "")));
    let fixed = serde_json::to_vec(&messages).unwrap().len() + 2;
    let history_bytes = (budget * 9 / 10)
        .checked_sub(fixed)
        .expect("固定提示词须为完整历史留下空间");
    let repeats = history_bytes / 7 / "history ".len();
    assert!(repeats > 0);
    (0..7)
        .map(|_| Message::text("assistant", "history ".repeat(repeats)))
        .collect()
}

async fn boot(
    root: &std::path::Path,
    url: &str,
) -> (Client, Vec<Message>, std::path::PathBuf) {
    let mut config = Config::demo();
    config.context_limit = 10000;
    config.output_reserve = 1024;
    config.roles[1].tools.clear();
    config.roles[1].system_prompt = "只读审查".into();
    config.agent.summary = magumu_knowledge::TaskModel {
        model: Some("p/summary".into()),
        fallback: Some(vec!["p/backup".into()]),
        thinking: Some(magumu_knowledge::Thinking::High),
    };
    config.agent.historian = magumu_knowledge::TaskModel {
        model: Some("p/historian".into()),
        fallback: Some(vec!["p/backup".into()]),
        thinking: Some(magumu_knowledge::Thinking::Low),
    };
    config.providers = vec![
        serde_json::from_value(json!({
            "name": "p",
            "adapter": "openai-chat-completions",
            "endpoint": url,
            "models": [
                {
                    "name": "foreground",
                    "model": "foreground",
                    "context_length": 10000,
                    "max_output_tokens": 1024
                },
                {
                    "name": "summary",
                    "model": "summary",
                    "context_length": 16000,
                    "max_output_tokens": 512
                },
                {
                    "name": "backup",
                    "model": "backup",
                    "context_length": 12000,
                    "max_output_tokens": 256
                },
                {
                    "name": "historian",
                    "model": "historian",
                    "context_length": 16000,
                    "max_output_tokens": 768
                }
            ]
        }))
        .unwrap(),
    ];
    let models: Models = ["foreground", "summary", "backup", "historian"]
        .into_iter()
        .map(|name| {
            let model = HttpModel::new(&HttpModelSettings {
                name: name.into(),
                endpoint: url.into(),
                model: name.into(),
                api_key_env: None,
                api_key: None,
                timeouts: Default::default(),
            })
            .unwrap();
            (format!("p/{name}"), Rc::new(model) as Rc<dyn Model>)
        })
        .collect::<BTreeMap<_, _>>();
    let snapshot = seed(root, in_budget_history(&config, root));
    let original = snapshot.sessions[&2].messages.clone();
    let path = root.join("journal.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    let client =
        start(config, models, Tools::default(), journal, snapshot).unwrap();
    let report = client
        .inspect_context(ContextInspectionRequest {
            agent: 1,
            draft: Some("continue".into()),
        })
        .await
        .unwrap();
    assert!(report.problem.is_none(), "{:?}", report.problem);
    let tokens = report.tokens.unwrap();
    assert!(tokens > report.input_budget * 4 / 5);
    assert!(tokens <= report.input_budget);
    let raw = report
        .request
        .unwrap()
        .messages
        .into_iter()
        .filter(|message| message.role == "assistant")
        .collect::<Vec<_>>();
    assert_eq!(raw, original, "前置条件：完整原文可放入硬预算");
    (client, original, path)
}

async fn turn(client: &Client) -> Id {
    client
        .command(Command::SendMessage {
            agent: 1,
            text: "continue".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}

async fn until(client: &Client, check: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if check(&snapshot) {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    match result {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let snapshot = client.snapshot().await.unwrap();
            panic!(
                "{error}: turns={:?}, runs={:?}, notices={:?}, layers={}",
                snapshot.turns,
                snapshot.runs,
                snapshot.notices,
                snapshot.sessions[&2].recovery.compartments.len()
            );
        }
    }
}

#[tokio::test]
async fn summary_http_fallback_and_historian_are_independent_of_foreground() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let server = tokio::task::spawn_local(async move {
                for (model, thinking, status, cap) in [
                    ("summary", Some("high"), 503, 512),
                    ("backup", Some("high"), 200, 256),
                    ("foreground", None, 200, 1024),
                    ("historian", Some("low"), 200, 768),
                    ("historian", Some("low"), 200, 384),
                ] {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    assert_eq!(body["model"], model);
                    assert_eq!(body["reasoning_effort"].as_str(), thinking);
                    assert!(body.get("tools").is_none());
                    assert_eq!(body["max_tokens"], cap);
                    response(&mut socket, status).await;
                }
            });
            let (client, original, path) = boot(root.path(), &url).await;
            let id = turn(&client).await;
            let snapshot = until(&client, |s| {
                s.turns[&id].execution.state == TaskState::Completed
                    || s.turns[&id].execution.state == TaskState::Failed
            })
            .await;
            assert_eq!(
                snapshot.turns[&id].execution.state,
                TaskState::Completed
            );
            assert_eq!(snapshot.sessions[&2].summaries.len(), 1);
            client
                .command(Command::Compress { agent: 1 })
                .await
                .unwrap();
            let snapshot = until(&client, |s| {
                s.sessions[&2].recovery.compartments.len() == 3
            })
            .await;
            assert_eq!(&snapshot.sessions[&2].messages[..7], &original);
            assert_eq!(
                snapshot.sessions[&2]
                    .recovery
                    .compartments
                    .iter()
                    .map(|layer| layer.level)
                    .collect::<Vec<_>>(),
                [1, 1, 2]
            );
            server.await.unwrap();
            client.shutdown().await.unwrap();
            let (_, restored) = Journal::open(&path).unwrap();
            assert_eq!(&restored.sessions[&2].messages[..7], &original);
            assert_eq!(restored.sessions[&2].recovery.compartments.len(), 3);
        })
        .await;
}

#[tokio::test]
async fn denied_summary_stops_fallback_and_retains_original_http_error() {
    summary_failure(403, None).await;
}

#[tokio::test]
async fn exhausted_summary_fallback_retains_the_first_error_and_originals() {
    summary_failure(503, Some(502)).await;
}

async fn summary_failure(status: u16, fallback_status: Option<u16>) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let server = tokio::task::spawn_local(async move {
                let mut attempts = vec![("summary", status)];
                if let Some(fallback_status) = fallback_status {
                    attempts.push(("backup", fallback_status));
                }
                attempts.push(("foreground", 200));
                for (model, status) in attempts {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    assert_eq!(body["model"], model);
                    assert_eq!(
                        body["max_tokens"],
                        match model {
                            "summary" => 512,
                            "backup" => 256,
                            "foreground" => 1024,
                            _ => unreachable!(),
                        }
                    );
                    if model == "foreground" {
                        assert_eq!(
                            body["messages"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .filter(|m| m["role"] == "assistant")
                                .count(),
                            7
                        );
                    }
                    response(&mut socket, status).await;
                }
            });
            let (client, original, path) = boot(root.path(), &url).await;
            let id = turn(&client).await;
            let snapshot = until(&client, |s| {
                s.turns[&id].execution.state == TaskState::Completed
                    || s.turns[&id].execution.state == TaskState::Failed
            })
            .await;
            assert_eq!(
                snapshot.turns[&id].execution.state,
                TaskState::Completed,
                "turn error={:?}; runs={:?}; notices={:?}",
                snapshot.turns[&id].execution.error,
                snapshot.runs,
                snapshot.notices,
            );
            assert_eq!(
                &snapshot.sessions[&2].messages[..original.len()],
                &original
            );
            assert!(snapshot.sessions[&2].summaries.is_empty());
            assert!(snapshot.notices.iter().any(|notice| {
                notice.contains(&status.to_string())
                    && notice.contains("SUMMARY_ORIGINAL_ERROR")
            }));
            if let Some(fallback_status) = fallback_status {
                assert!(snapshot.notices.iter().all(|notice| {
                    !notice.contains(&fallback_status.to_string())
                }));
            }
            server.await.unwrap();
            client.shutdown().await.unwrap();
            let (_, restored) = Journal::open(&path).unwrap();
            assert_eq!(&restored.sessions[&2].messages[..7], &original);
            assert_eq!(restored.notices, snapshot.notices);
        })
        .await;
}

#[tokio::test]
async fn cancelling_summary_closes_http_and_never_calls_fallback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let (client, original, _) = boot(root.path(), &url).await;
            let id = turn(&client).await;
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(request(&mut socket).await["model"], "summary");
            client
                .command(Command::CancelCurrent { agent: 1 })
                .await
                .unwrap();
            let snapshot = until(&client, |s| {
                s.turns[&id].execution.state == TaskState::Cancelled
            })
            .await;
            assert_eq!(&snapshot.sessions[&2].messages[..7], &original);
            assert!(snapshot.sessions[&2].summaries.is_empty());
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(
                    Duration::from_secs(3),
                    socket.read(&mut byte)
                )
                .await
                .unwrap()
                .unwrap(),
                0
            );
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(30),
                    listener.accept()
                )
                .await
                .is_err()
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn responses_thinking_is_encoded_as_reasoning_effort_over_real_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use magumu_knowledge::Thinking;
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/responses", listener.local_addr().unwrap());
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = request(&mut socket).await;
                assert_eq!(body["reasoning"]["effort"], "low");
                assert!(body.get("reasoning_effort").is_none());
                assert_eq!(body["store"], false);
                let frame = json!({
                    "type": "response.completed",
                    "response": {"status": "completed", "output": []}
                });
                let body = format!("data: {frame}\n\n");
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len(),
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let model = ResponsesModel::new(&HttpModelSettings {
                name: "responses".into(),
                endpoint: url,
                model: "local".into(),
                api_key_env: None,
                api_key: None,
                timeouts: Default::default(),
            })
            .unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            model
                .generate(
                    ModelRequest {
                        audit: None,
                        thinking: Some(Thinking::Low),
                        cache_key: None,
                        messages: vec![Message::text("user", "local input")],
                        tools: vec![],
                        output_limit: Some(128),
                    },
                    tx,
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(rx.recv().await.is_some());
            server.await.unwrap();
        })
        .await;
}
