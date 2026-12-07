//! 实际模型调用边界捕获：投影、重启恢复及不重放原工具。
use magumu_context::RecoveryStateExt;
use magumu_run_controller::*;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
#[path = "context_requests/tool_retention.rs"]
mod tool_retention;

struct CaptureModel {
    requests: Rc<RefCell<Vec<ModelRequest>>>,
    responses: RefCell<VecDeque<Vec<ModelEvent>>>,
}
impl Model for CaptureModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.requests.borrow_mut().push(request);
        let response = self
            .responses
            .borrow_mut()
            .pop_front()
            .expect("unexpected model request");
        Box::pin(async move {
            for event in response {
                events.send(event).await.map_err(|_| Error::Interrupted)?;
            }
            Ok(())
        })
    }
}

fn call(name: &str) -> Vec<ModelEvent> {
    vec![
        ModelEvent::Call(ToolCall {
            id: "same-provider-call-id".into(),
            name: name.into(),
            arguments: json!({"session": 2, "message": 901, "part": "content", "limit": 8192}),
        }),
        ModelEvent::Finished,
    ]
}

fn model(
    responses: Vec<Vec<ModelEvent>>,
) -> (Models, Rc<RefCell<Vec<ModelRequest>>>) {
    let requests = Rc::new(RefCell::new(vec![]));
    let model = Rc::new(CaptureModel {
        requests: requests.clone(),
        responses: RefCell::new(responses.into()),
    });
    (
        BTreeMap::from([("test".into(), model as Rc<dyn Model>)]),
        requests,
    )
}

fn config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.context_limit = 100000;
    let role = config
        .roles
        .iter_mut()
        .find(|role| role.name == "reviewer")
        .unwrap();
    role.tools
        .extend(["ctx_reduce", "ctx_expand", "ctx_search"].map(String::from));
    role.tools.sort();
    role.tools.dedup();
    config
}

async fn run_turn(client: &Client) -> Snapshot {
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "合成回收验证\n真实模型请求".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.turns[&turn].execution.state == TaskState::Completed {
                return snapshot;
            }
            assert_ne!(
                snapshot.turns[&turn].execution.state,
                TaskState::Failed,
                "{:?}",
                snapshot.turns[&turn].execution.error
            );
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

fn seed(root: &std::path::Path, mut snapshot: Snapshot) -> Snapshot {
    snapshot.next_id = 2;
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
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
    snapshot.sessions.insert(
        2,
        Session {
            id: 2,
            messages: vec![
                Message::text(
                    "user",
                    format!("ORIGINAL_SENTINEL {}", "old ".repeat(1000)),
                ),
                Message::text("assistant", "tail ".repeat(3000)),
            ],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
            recovery: RecoveryState {
                next_message: 900,
                ..Default::default()
            },
        },
    );
    snapshot
}

#[tokio::test]
async fn deleted_source_is_absent_from_public_search_and_local_tool_without_knowledge()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut snapshot = seed(root.path(), Snapshot::default());
            let session = snapshot.sessions.get_mut(&2).unwrap();
            session.messages.push(Message::text("user", "current"));
            synchronize(session).unwrap();
            let deleted = session.recovery.sources[0].reference.clone();
            session.recovery.deleted_sources.push(deleted.message);
            // 仍可检索的回收原文不能被墓碑过滤一并丢弃。
            let safe = session.recovery.sources[1].reference.clone();
            session.recovery.reduce(&session.messages, safe, 0).unwrap();
            session.recovery.rebuild(
                &session.messages,
                3,
                &ProjectionProtection::default(),
                true,
                "test",
            );
            let application = Application::new();
            application.start().await.unwrap();
            application
                .install::<components::context::ContextService>(
                    components::context::ContextServiceInputs {
                        application: application.clone(),
                    },
                )
                .await
                .unwrap();
            let scope = application
                .scope(
                    "public-search",
                    vec![components::context::INTERFACE.into()],
                )
                .await
                .unwrap();
            let service = components::context::ContextServiceClient::new(
                scope.require(components::context::INTERFACE).await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let hits = service
                .search(components::context::HistorySearch {
                    session: session.clone(),
                    query: "ORIGINAL_SENTINEL".into(),
                    limit: 10,
                })
                .await
                .unwrap();
            let public_leaked = !hits.is_empty();
            assert_eq!(
                service
                    .expand(components::context::RecoveryRead {
                        session: session.clone(),
                        source: deleted,
                        offset: 0,
                        limit: 100,
                    })
                    .await
                    .unwrap(),
                Err(RecoveryError::SourceDeleted)
            );
            assert_eq!(
                service
                    .search(components::context::HistorySearch {
                        session: session.clone(),
                        query: "tail".into(),
                        limit: 10,
                    })
                    .await
                    .unwrap()
                    .len(),
                1
            );
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();

            let (models, requests) = model(vec![
                vec![
                    ModelEvent::Call(ToolCall {
                        id: "search-deleted".into(),
                        name: "ctx_search".into(),
                        arguments: json!({"query": "ORIGINAL_SENTINEL"}),
                    }),
                    ModelEvent::Finished,
                ],
                vec![ModelEvent::Text("checked".into()), ModelEvent::Finished],
            ]);
            let client = start(
                config(),
                models,
                Tools::default(),
                Journal::memory(),
                snapshot,
            )
            .unwrap()
            .client;
            let result = run_turn(&client).await;
            {
                let requests = requests.borrow();
                assert!(!requests[0].messages.iter().any(|message| {
                    message.content.contains("ORIGINAL_SENTINEL")
                }));
                let tool = requests[1]
                    .messages
                    .iter()
                    .find(|m| m.role == "tool")
                    .unwrap();
                assert!(
                    !tool.content.contains("ORIGINAL_SENTINEL"),
                    "{}",
                    tool.content
                );
                assert!(!public_leaked, "public search leaked deleted preview");
                let body: serde_json::Value = serde_json::from_str(
                    &tool.content[tool.content.find('{').unwrap()..],
                )
                .unwrap();
                assert_eq!(body, json!({"ok": true, "result": {"hits": []}}));
                assert!(
                    result.sessions[&2].messages[0]
                        .content
                        .contains("ORIGINAL_SENTINEL")
                );
            }
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn local_expand_and_reduce_report_typed_deleted_source_without_knowledge()
{
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut snapshot = seed(root.path(), Snapshot::default());
            let session = snapshot.sessions.get_mut(&2).unwrap();
            synchronize(session).unwrap();
            let deleted = session.recovery.sources[0].reference.message;
            session.recovery.deleted_sources.push(deleted);
            let responses = ["ctx_expand", "ctx_reduce"]
                .into_iter()
                .map(|name| {
                    vec![
                        ModelEvent::Call(ToolCall {
                            id: name.into(),
                            name: name.into(),
                            arguments: json!({"message":deleted}),
                        }),
                        ModelEvent::Finished,
                    ]
                })
                .chain([vec![
                    ModelEvent::Text("checked".into()),
                    ModelEvent::Finished,
                ]])
                .collect();
            let (models, _) = model(responses);
            let client = start(
                config(),
                models,
                Tools::default(),
                Journal::memory(),
                snapshot,
            )
            .unwrap()
            .client;
            let snapshot = run_turn(&client).await;
            assert_eq!(snapshot.tools.len(), 2);
            for tool in &snapshot.tools {
                assert_eq!(
                    tool.error,
                    Some(Error::Knowledge(
                        magumu_knowledge::Error::DeletedSource
                    ))
                );
            }
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stamp_waits_for_idle_boundary_and_restart_expands_without_replay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("synthetic.jsonl");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let snapshot = seed(root.path(), snapshot);
            let (models, requests) = model(vec![
                call("ctx_reduce"),
                vec![
                    ModelEvent::Text("回收已观察".into()),
                    ModelEvent::Finished,
                ],
            ]);
            let client =
                start(config(), models, Tools::default(), journal, snapshot)
                    .unwrap()
                    .client;
            let snapshot = run_turn(&client).await;
            assert!(
                requests.borrow()[0].messages.iter().any(|message| message
                    .content
                    .contains("ORIGINAL_SENTINEL"))
            );
            assert!(
                requests.borrow()[1].messages.iter().any(|message| message
                    .content
                    .contains("ORIGINAL_SENTINEL"))
            );
            assert!(matches!(
                snapshot.sessions[&2].recovery.operations[0].status,
                ProjectionStatus::Pending
            ));
            assert_eq!(snapshot.tools.len(), 1);
            client.shutdown().await.unwrap();
            drop(client);

            let (journal, mut recovered) = Journal::open(&path).unwrap();
            assert!(
                recovered.sessions[&2].messages[0]
                    .content
                    .contains("ORIGINAL_SENTINEL")
            );
            let (models, requests) = model(vec![
                call("ctx_expand"),
                vec![
                    ModelEvent::Text("恢复已观察".into()),
                    ModelEvent::Finished,
                ],
            ]);
            // 模拟真实会话空闲到期，不等待五分钟，也不改任何原文/回收记录。
            recovered
                .sessions
                .get_mut(&2)
                .unwrap()
                .recovery
                .materialized
                .as_mut()
                .unwrap()
                .last_used_ms = 0;
            let client =
                start(config(), models, Tools::default(), journal, recovered)
                    .unwrap()
                    .client;
            let snapshot = run_turn(&client).await;
            assert!(
                !requests.borrow()[0].messages.iter().any(|message| message
                    .content
                    .contains("ORIGINAL_SENTINEL"))
            );
            assert!(
                requests.borrow()[1].messages.iter().any(|message| message
                    .content
                    .contains("ORIGINAL_SENTINEL"))
            );
            assert_eq!(snapshot.tools.len(), 2);
            assert_eq!(
                snapshot
                    .tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                ["ctx_reduce", "ctx_expand"]
            );
            assert_eq!(
                snapshot.sessions[&2].recovery.sources[0].reference.message,
                901
            );
            client.shutdown().await.unwrap();
        })
        .await;
}

/// 回环服务器抓供应商真实HTTP正文，不能只证明内存投影函数返回了某个值。
#[tokio::test]
async fn loopback_http_observes_drop_then_exact_expansion() {
    tokio::task::LocalSet::new()
        .run_until(loopback_projection_scenario())
        .await;
}

async fn loopback_projection_scenario() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(async move {
        let mut requests = Vec::new();
        for name in [Some("ctx_reduce"), None, Some("ctx_expand"), None] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_http(&mut socket).await;
            requests.push(request);
            let delta = match name {
                Some(name) => json!({"tool_calls": [{
                    "index": 0, "id": format!("{name}-call"), "type": "function",
                    "function": {"name": name, "arguments": if name == "ctx_reduce" {
                        json!({"drop":"901", "part":"content"})
                    } else {
                        json!({"start":901, "end":901, "verbose":false,
                            "limit":8192})
                    }.to_string()}
                }]}),
                None => json!({"content": "验证结束"}),
            };
            let frame = json!({"choices": [{"delta": delta,
                "finish_reason": if name.is_some() { "tool_calls" } else { "stop" }
            }]});
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n",
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    let root = tempfile::tempdir().unwrap();
    let http = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: format!("http://{address}/v1/chat/completions"),
        model: "local-fixture".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let models =
        BTreeMap::from([("test".into(), Rc::new(http) as Rc<dyn Model>)]);
    let path = root.path().join("idle-projection.jsonl");
    let (journal, empty) = Journal::open(&path).unwrap();
    let client = start(
        config(),
        models.clone(),
        Tools::default(),
        journal,
        seed(root.path(), empty),
    )
    .unwrap()
    .client;
    let first = run_turn(&client).await;
    assert!(matches!(
        first.sessions[&2].recovery.operations[0].status,
        ProjectionStatus::Pending
    ));
    client.shutdown().await.unwrap();
    let (journal, mut recovered) = Journal::open(&path).unwrap();
    recovered
        .sessions
        .get_mut(&2)
        .unwrap()
        .recovery
        .materialized
        .as_mut()
        .unwrap()
        .last_used_ms = 0;
    let client = start(config(), models, Tools::default(), journal, recovered)
        .unwrap()
        .client;
    let snapshot = run_turn(&client).await;
    let requests = server.await.unwrap();
    let records = snapshot
        .runs
        .values()
        .flat_map(|run| &run.requests)
        .collect::<Vec<_>>();
    assert_eq!(records.len(), requests.len());
    for record in records {
        let usage = record.context_usage.as_ref().unwrap();
        assert_eq!(
            usage.input,
            usage.segments.iter().map(|part| part.tokens).sum::<usize>()
        );
        assert!(usage.estimated_parts);
        assert!(usage.segments.iter().any(|segment| {
            segment.part == ContextUsagePart::Current && segment.tokens > 0
        }));
        assert!(usage.segments.iter().any(|segment| {
            segment.part == ContextUsagePart::Runtime && segment.tokens > 0
        }));
    }
    assert!(
        requests[0]["messages"]
            .to_string()
            .contains("ORIGINAL_SENTINEL")
    );
    let prefix = requests[0]["messages"].as_array().unwrap();
    let next = requests[1]["messages"].as_array().unwrap();
    assert_eq!(
        &prefix[..prefix.len() - 1],
        &next[..prefix.len() - 1],
        "真实HTTP中只有尾部运行状态和新增消息可以变化"
    );
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("ORIGINAL_SENTINEL")
    );
    assert!(
        !requests[2]["messages"]
            .to_string()
            .contains("ORIGINAL_SENTINEL")
    );
    assert!(
        requests[3]["messages"]
            .to_string()
            .contains("ORIGINAL_SENTINEL")
    );
    assert_eq!(
        snapshot.sessions[&2].recovery.sources[0].reference.message,
        901
    );
    assert_eq!(
        snapshot.sessions[&2].messages[0]
            .content
            .matches("ORIGINAL_SENTINEL")
            .count(),
        1
    );
    // slash服务可直接复用同一Actor边缘，不生成额外模型请求。
    let page = client
        .context_tool(
            1,
            ContextTool::Expand,
            json!({"tag":"901:content", "offset":1, "limit":5}),
        )
        .await
        .unwrap();
    let expected = snapshot.sessions[&2].messages[0]
        .content
        .chars()
        .skip(1)
        .take(5)
        .collect::<String>();
    assert_eq!(page["page"]["Ok"]["pages"][0]["text"], expected);
    assert!(
        client
            .context_tool(1, ContextTool::Reduce, json!({"drop":"901,99999"}))
            .await
            .is_err()
    );
    assert!(
        client
            .context_tool(
                1,
                ContextTool::Search,
                json!({"query":"needle", "principal":"maintenance"})
            )
            .await
            .is_err()
    );
    assert!(matches!(
        client
            .context_tool(
                1,
                ContextTool::Search,
                json!({"query":"needle", "from":"2025-02-29"})
            )
            .await,
        Err(Error::InvalidArguments(_))
    ));
    assert!(matches!(
        client
            .context_tool(
                1,
                ContextTool::Memory,
                json!({"action":"write", "content":"不允许越过角色写权限"})
            )
            .await,
        Err(Error::PermissionDenied(_))
    ));
    let dated = client
        .context_tool(
            1,
            ContextTool::Search,
            json!({"query":"ORIGINAL_SENTINEL", "from":"9999-01-01",
            "to":"9999-01-01", "offset":0, "limit":1}),
        )
        .await
        .unwrap();
    assert_eq!(dated["hits"], json!([]));
    assert!(dated["date_basis"].as_str().unwrap().contains("UTC"));
    let after_user = client.snapshot().await.unwrap();
    assert_eq!(after_user.runs.len(), snapshot.runs.len());
    for (id, run) in &snapshot.runs {
        assert_eq!(after_user.runs[id].requests.len(), run.requests.len());
    }
    client.shutdown().await.unwrap();
    let (_, restored) = Journal::open(&path).unwrap();
    for (id, run) in &snapshot.runs {
        assert_eq!(
            restored.runs[id].requests[0].context_usage,
            run.requests[0].context_usage
        );
    }
}

async fn read_http(socket: &mut tokio::net::TcpStream) -> serde_json::Value {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = socket.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
        assert!(bytes.len() < 256 * 1024);
        let Some(end) =
            bytes.windows(4).position(|window| window == b"\r\n\r\n")
        else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..end]);
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        if bytes.len() >= end + 4 + length {
            return serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                .unwrap();
        }
    }
}

#[tokio::test]
async fn explicit_historian_publishes_two_layers_outside_actor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut snapshot = seed(root.path(), Snapshot::default());
            snapshot.sessions.get_mut(&2).unwrap().messages = (0..8)
                .map(|index| {
                    Message::text(
                        "assistant",
                        format!("来源{index} {}", "证据".repeat(100)),
                    )
                })
                .collect();
            let source_digest = digest(&snapshot.sessions[&2].messages[..4]);
            snapshot
                .sessions
                .get_mut(&2)
                .unwrap()
                .summaries
                .push(Summary {
                    start: 0,
                    end: 4,
                    source_digest,
                    text: "OLD_SUMMARY".into(),
                    generator: "fixture".into(),
                    active: true,
                });
            let (models, requests) = model(vec![
                vec![
                    ModelEvent::Text("P1:事实、来源与待办".into()),
                    ModelEvent::Finished,
                ],
                vec![
                    ModelEvent::Text("P2:已验证摘要".into()),
                    ModelEvent::Finished,
                ],
            ]);
            let client = start(
                config(),
                models,
                Tools::default(),
                Journal::memory(),
                snapshot,
            )
            .unwrap()
            .client;
            client
                .command(Command::Compress { agent: 1 })
                .await
                .unwrap();
            let published = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                async {
                    let mut events = client.subscribe();
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if snapshot.sessions[&2].recovery.compartments.len()
                            == 2
                        {
                            return snapshot;
                        }
                        events.recv().await.unwrap();
                    }
                },
            )
            .await
            .unwrap();
            assert_eq!(requests.borrow().len(), 2);
            assert!(
                requests
                    .borrow()
                    .iter()
                    .all(|request| request.tools.is_empty())
            );
            assert_eq!(published.sessions[&2].recovery.historian_generation, 1);
            assert_eq!(published.sessions[&2].recovery.operations.len(), 4);
            assert!(published.tools.is_empty());
            assert_eq!(published.sessions[&2].messages.len(), 8);
            let (projection, _) = ContextBuilder {
                limit: 100000,
                output_reserve: 4096,
                margin: 1024,
            }
            .build(&published.sessions[&2], "", "", &[], &DemoModel)
            .unwrap();
            assert!(
                projection
                    .iter()
                    .any(|message| message.content.contains("P2:已验证摘要"))
            );
            assert!(
                !projection
                    .iter()
                    .any(|message| message.content.contains("OLD_SUMMARY"))
            );
            client
                .command(Command::RebuildContext { agent: 1 })
                .await
                .unwrap();
            let reset = client.snapshot().await.unwrap();
            assert!(reset.sessions[&2].recovery.compartments.is_empty());
            assert!(reset.sessions[&2].recovery.operations.is_empty());
            assert_eq!(reset.sessions[&2].recovery.sources.len(), 8);
            client.shutdown().await.unwrap();
        })
        .await;
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
