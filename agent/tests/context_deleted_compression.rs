//! 墓碑必须在生成前阻断；捕获真实 Worker 与显式 Historian 的模型请求。
use next_agent::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type Requests = Rc<RefCell<Vec<ModelRequest>>>;
struct Capture(Requests);
impl Model for Capture {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.borrow_mut().push(request);
        Box::pin(async move {
            events
                .send(ModelEvent::Text("safe summary or reply".into()))
                .await
                .unwrap();
            events.send(ModelEvent::Finished).await.unwrap();
            Ok(())
        })
    }
}

fn seed(root: &std::path::Path) -> Snapshot {
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Default::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            id: 1,
            name: "synthetic".into(),
            role: "reviewer".into(),
            model: "test".into(),
            workspace: root.into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    let mut session = Session {
        id: 2,
        messages: (0..12)
            .map(|index| {
                Message::text(
                    "assistant",
                    if index == 0 {
                        "DELETED_COMPRESSION_SECRET".into()
                    } else {
                        format!("SAFE_{index} {}", "data ".repeat(400))
                    },
                )
            })
            .collect(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    session
        .recovery
        .deleted_sources
        .push(session.recovery.sources[0].reference.message);
    snapshot.sessions.insert(2, session);
    snapshot
}

async fn wait_for(client: &Client, task: Option<Id>) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if let Some(task) = task {
                assert_ne!(
                    snapshot.tasks[&task].state,
                    TaskState::Failed,
                    "{:?}",
                    snapshot.tasks[&task].error
                );
                if snapshot.tasks[&task].state == TaskState::AwaitingReview {
                    return snapshot;
                }
            } else if !snapshot.sessions[&2].recovery.compartments.is_empty() {
                return snapshot;
            } else if !snapshot.notices.is_empty() {
                panic!("Historian failed: {:?}", snapshot.notices);
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

async fn exercise(explicit: bool) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("raw.jsonl");
    let (journal, _) = Journal::open(&path).unwrap();
    let snapshot = seed(root.path());
    let original = serde_json::to_string(&snapshot.sessions[&2].messages).unwrap();
    let (model, requests, server) = http_capture(2).await;
    let models = BTreeMap::from([("test".into(), model)]);
    let mut config = Config::demo();
    config.context_limit = 30000;
    config.output_reserve = 2000;
    let client = start(config, models, Tools::default(), journal, snapshot).unwrap();
    let task = if explicit {
        client
            .command(Command::Compress { agent: 1 })
            .await
            .unwrap();
        None
    } else {
        let task = client
            .command(Command::CreateTask {
                title: "compress".into(),
                acceptance: "capture".into(),
                parent: None,
                dependencies: vec![],
            })
            .await
            .unwrap();
        client
            .command(Command::Assign {
                task,
                agent: 1,
                revision: 0,
            })
            .await
            .unwrap();
        Some(task)
    };
    // 即使发布失败也先检查实际输入，不能用最终错误掩盖正文已发出。
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if !requests.borrow().is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(result.is_ok());
    assert!(
        requests.borrow().iter().all(|request| !request["messages"]
            .to_string()
            .contains("DELETED_COMPRESSION_SECRET")),
        "deleted body was sent to model before publication"
    );
    let result = wait_for(&client, task).await;
    server.await.unwrap();
    assert!(requests.borrow().iter().all(|request| {
        !request["messages"]
            .to_string()
            .contains("DELETED_COMPRESSION_SECRET")
    }));
    assert!(
        requests
            .borrow()
            .iter()
            .any(|request| request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains(if explicit {
                    "P1"
                } else {
                    "Summarize historical DATA"
                })),
        "compression never ran"
    );
    if explicit {
        let layer = &result.sessions[&2].recovery.compartments[0];
        assert_eq!(layer.sources.len(), 7);
        assert_eq!(layer.sources[0].message, 2);
    } else {
        let summary = &result.sessions[&2].summaries[0];
        assert_eq!((summary.start, summary.end), (1, 9));
    }
    client.shutdown().await.unwrap();
    drop(client);
    let (_, restored) = Journal::open(&path).unwrap();
    let messages = &restored.sessions[&2].messages;
    let original_len = if explicit { messages.len() } else { 12 };
    assert_eq!(
        serde_json::to_string(&messages[..original_len]).unwrap(),
        original
    );
    assert!(messages[0].content.contains("DELETED_COMPRESSION_SECRET"));
}

type HttpRequests = Rc<RefCell<Vec<serde_json::Value>>>;
/// 捕获供应商线上格式，且只监听回环地址，不接触付费服务。
async fn http_capture(count: usize) -> (Rc<dyn Model>, HttpRequests, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Rc::new(RefCell::new(vec![]));
    let captured = requests.clone();
    let server = tokio::task::spawn_local(async move {
        for _ in 0..count {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0);
                bytes.extend_from_slice(&buffer[..read]);
                let Some(end) = bytes.windows(4).position(|s| s == b"\r\n\r\n") else {
                    continue;
                };
                let headers = String::from_utf8_lossy(&bytes[..end]);
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                if bytes.len() < end + 4 + length {
                    continue;
                }
                captured
                    .borrow_mut()
                    .push(serde_json::from_slice(&bytes[end + 4..end + 4 + length]).unwrap());
                break;
            }
            let frame = serde_json::json!({
                "choices": [{
                    "delta": {
                        "content": "safe summary or reply"
                    },
                    "finish_reason": "stop"
                }]
            });
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let model = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: format!("http://{address}/v1/chat/completions"),
        model: "local-fixture".into(),
        api_key_env: None,
        timeouts: Default::default(),
    })
    .unwrap();
    (Rc::new(model), requests, server)
}

#[tokio::test]
async fn automatic_compression_never_sends_deleted_body_and_preserves_journal() {
    tokio::task::LocalSet::new()
        .run_until(exercise(false))
        .await;
}

#[tokio::test]
async fn explicit_historian_never_sends_deleted_body_and_preserves_journal() {
    tokio::task::LocalSet::new().run_until(exercise(true)).await;
}

#[tokio::test]
async fn deleted_tool_group_is_excluded_atomically_and_empty_range_never_generates() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            for deleted_ordinal in [1, 2] {
                let mut snapshot = seed(root.path());
                let session = snapshot.sessions.get_mut(&2).unwrap();
                session.messages[1].calls.push(ToolCall {
                    id: "tool-group".into(),
                    name: "read".into(),
                    arguments: serde_json::json!({
                        "data": "GROUP_ARGUMENT_SENTINEL"
                    }),
                });
                session.messages[2].role = "tool".into();
                session.messages[2].call_id = Some("tool-group".into());
                session.messages[2].content = "GROUP_RESULT_SENTINEL".into();
                session.recovery = RecoveryState::default();
                synchronize(session).unwrap();
                session
                    .recovery
                    .deleted_sources
                    .push(session.recovery.sources[deleted_ordinal].reference.message);
                let original = serde_json::to_string(&session.messages).unwrap();
                let requests = Rc::new(RefCell::new(vec![]));
                let model = Rc::new(Capture(requests.clone()));
                let builder = ContextBuilder {
                    limit: 40000,
                    output_reserve: 2000,
                    margin: 100,
                };
                let summary = builder
                    .compress(session, model.clone(), CancellationToken::new())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!((summary.start, summary.end), (3, 8));
                let mut plan = HistorianPlan::closed(session.clone(), vec![1000]);
                let layers = generate_compartments(
                    plan.clone(),
                    builder.clone(),
                    model.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
                assert_eq!(layers[0].sources[0].message, 4);
                let mut state = session.recovery.clone();
                state
                    .publish_layers(&session.messages, 0, 0, layers)
                    .unwrap();
                assert!(requests.borrow().iter().all(|request| {
                    let body = serde_json::to_string(&request.messages).unwrap();
                    !body.contains("GROUP_ARGUMENT_SENTINEL")
                        && !body.contains("GROUP_RESULT_SENTINEL")
                        && body.contains("[message 3]")
                }));
                assert_eq!(serde_json::to_string(&session.messages).unwrap(), original);

                // 空范围不能发出请求，也不能推进发布范围。
                plan.session
                    .recovery
                    .deleted_sources
                    .push(plan.session.recovery.sources[7].reference.message);
                assert_eq!(plan.validate(), Err(RecoveryError::SourceDeleted));
                let count = requests.borrow().len();
                assert!(
                    builder
                        .compress(&plan.session, model.clone(), CancellationToken::new())
                        .await
                        .unwrap()
                        .is_none()
                );
                let result =
                    generate_compartments(plan, builder, model, CancellationToken::new()).await;
                assert!(matches!(result,
                    Err(Error::Protocol(error)) if error == "SourceDeleted"));
                assert_eq!(requests.borrow().len(), count);
            }
        })
        .await;
}
