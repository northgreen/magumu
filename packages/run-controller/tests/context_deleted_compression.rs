//! 墓碑必须在生成前阻断；捕获真实 Worker 与显式 Historian 的模型请求。
#[path = "support/budget_fixture.rs"]
mod budget_fixture;

use magumu_context::RUNTIME_RULES;
use magumu_context::{ProjectIdentityExt, RecoveryStateExt};
use magumu_run_controller::runtime_prompt::RuntimePromptExt;
use magumu_run_controller::*;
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

async fn wait_for(client: &Client, turn: Option<Id>) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if let Some(turn) = turn {
                assert_ne!(
                    snapshot.turns[&turn].execution.state,
                    TaskState::Failed,
                    "{:?}",
                    snapshot.turns[&turn].execution.error
                );
                if snapshot.turns[&turn].execution.state == TaskState::Completed
                {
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
    let (model, requests, server) = http_capture(2).await;
    let mut config = AgentSettings::demo();
    // 固定压缩阈值夹具的规则成本；默认角色模板独立验证。
    config.roles[1].system_prompt = "只读审查，保留来源与原文".into();
    // 固定工具集合，使旧原文位于软压缩阈值和硬上限之间。
    // 新增工具Schema的成本由预算测试覆盖；墓碑与双请求断言保持。
    config.roles[1].tools = vec!["fs.list".into()];
    config.context_limit = 33000;
    config.output_reserve = 2000;
    let tools = Tools::default();
    let selected = tools
        .snapshot()
        .into_iter()
        .filter(|tool| config.roles[1].tools.contains(&tool.name))
        .collect::<Vec<_>>();
    let mut runtime =
        runtime_prompt::RuntimePrompt::at(std::time::SystemTime::now());
    runtime.provider = "本地组件".into();
    let history = budget_fixture::runtime_history(
        &config,
        root.path(),
        model.as_ref(),
        &selected,
        runtime,
        11,
    );
    let mut snapshot = seed(root.path());
    let session = snapshot.sessions.get_mut(&2).unwrap();
    session.messages.splice(1.., history);
    session.recovery = RecoveryState {
        project: ProjectIdentity::session_workspace(root.path()),
        ..Default::default()
    };
    synchronize(session).unwrap();
    session
        .recovery
        .deleted_sources
        .push(session.recovery.sources[0].reference.message);
    let original = serde_json::to_string(&session.messages).unwrap();
    let models = BTreeMap::from([("test".into(), model)]);
    let client = start(config, models, tools, journal, snapshot)
        .unwrap()
        .client;
    if !explicit {
        let report = client
            .inspect_context(ContextInspectionRequest {
                agent: 1,
                draft: Some("compress\ncapture".into()),
            })
            .await
            .unwrap();
        assert!(report.problem.is_none(), "{:?}", report.problem);
        let measured = report.tokens.unwrap();
        assert!(measured > report.input_budget * 4 / 5);
        assert!(measured <= report.input_budget);
    }
    let turn = if explicit {
        client
            .command(Command::Compress { agent: 1 })
            .await
            .unwrap();
        None
    } else {
        let turn = client
            .command(Command::SendMessage {
                agent: 1,
                text: "compress\ncapture".into(),
                blocks: vec![],
            })
            .await
            .unwrap();
        Some(turn)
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
    let result = wait_for(&client, turn).await;
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap_or_else(|_| {
            panic!(
                "expected compression and reply requests: received {}; summaries={:?}",
                requests.borrow().len(),
                result.sessions[&2].summaries
            )
        })
        .unwrap();
    assert!(requests.borrow().iter().all(|request| {
        !request["messages"]
            .to_string()
            .contains("DELETED_COMPRESSION_SECRET")
    }));
    assert!(
        requests.borrow().iter().any(|request| {
            request["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains(if explicit {
                    "P1"
                } else {
                    "Summarize historical DATA"
                })
        }),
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
async fn http_capture(
    count: usize,
) -> (Rc<dyn Model>, HttpRequests, tokio::task::JoinHandle<()>) {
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
                let Some(end) = bytes.windows(4).position(|s| s == b"\r\n\r\n")
                else {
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
                captured.borrow_mut().push(
                    serde_json::from_slice(&bytes[end + 4..end + 4 + length])
                        .unwrap(),
                );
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
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    (Rc::new(model), requests, server)
}

#[tokio::test]
async fn automatic_compression_never_sends_deleted_body_and_preserves_journal()
{
    tokio::task::LocalSet::new()
        .run_until(exercise(false))
        .await;
}

#[tokio::test]
async fn explicit_historian_never_sends_deleted_body_and_preserves_journal() {
    tokio::task::LocalSet::new().run_until(exercise(true)).await;
}

/// 非零摘要起点前的历史仍须降级，并在真实 Worker 请求中保留工具弧。
#[tokio::test]
async fn summary_prefix_history_obeys_budget_and_preserves_absolute_sources() {
    tokio::task::LocalSet::new()
        .run_until(async {
            // 准备：长旧助手、旧工具弧、墓碑和可压缩后缀。
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("prefix-budget.jsonl");
            let (journal, _) = Journal::open(&path).unwrap();
            let mut snapshot = seed(root.path());
            let session = snapshot.sessions.get_mut(&2).unwrap();
            let (model, requests, server) = http_capture(3).await;
            let mut config = AgentSettings::demo();
            config.roles[1].system_prompt = "只读审查，保留来源与原文".into();
            config.roles[1].tools.clear();
            let builder = ContextBuilder {
                // 公共规范计入总预算，保留本例原有的历史负载临界点。
                limit: 30000 + RUNTIME_RULES.len(),
                output_reserve: 2000,
                margin: 512,
            };
            // 助手正文自身超过硬预算，旧工具回收后仍触发助手摘录。
            // 与公共夹具一致按 ASCII/4 生成，再以实际模型计数复核。
            let mut old_assistant =
                Message::text("assistant", "OLD_ASSISTANT_BODY ");
            let fixed = model
                .input_tokens(std::slice::from_ref(&old_assistant), &[])
                .unwrap();
            let target = builder.budget().unwrap() + builder.margin;
            let bytes = target
                .checked_sub(fixed)
                .expect("旧助手压力正文须有正预算")
                .checked_mul(4)
                .expect("ASCII 压力正文大小溢出");
            assert!(
                old_assistant.content.len() + bytes <= 1024 * 1024,
                "旧助手压力夹具超过 1MiB 上限"
            );
            old_assistant.content.push_str(&"a".repeat(bytes));
            let mut call = Message::text("assistant", "old call");
            call.calls.push(ToolCall {
                id: "prefix-call".into(),
                name: "history.read".into(),
                arguments: serde_json::json!({}),
            });
            let mut result = Message::text(
                "tool",
                serde_json::json!({
                    "ok": true,
                    "result": {"text": "OLD_TOOL_BODY ".repeat(5000)}
                })
                .to_string(),
            );
            result.call_id = Some("prefix-call".into());
            session.messages.splice(0..0, [old_assistant, call, result]);
            config.context_limit = builder.limit;
            config.output_reserve = builder.output_reserve;
            let mut runtime =
                runtime_prompt::RuntimePrompt::at(std::time::SystemTime::now());
            runtime.provider = "本地组件".into();
            // 前缀助手降级后，后缀仍须达到真实 Worker 的软压缩阈值。
            // 保持消息数量与绝对来源索引，按实际 Request 生成受限正文。
            let mut suffix = budget_fixture::runtime_history(
                &config,
                root.path(),
                model.as_ref(),
                &[],
                runtime,
                11,
            );
            // 压力来源为用户历史，助手摘录后仍保留软阈值以上的正文。
            // 助手长篇会随source0一起摘录，无法验证Worker自动压缩路径。
            for message in &mut suffix {
                message.role = "user".into();
            }
            session.messages.splice(4.., suffix);
            session.recovery = RecoveryState {
                project: ProjectIdentity::session_workspace(root.path()),
                ..Default::default()
            };
            synchronize(session).unwrap();
            let deleted = session.recovery.sources[3].reference.message;
            session.recovery.deleted_sources.push(deleted);
            let original = serde_json::to_string(&session.messages).unwrap();
            let original_len = session.messages.len();
            // 触发候选投影；旧实现在此返回 ContextBudgetExceeded。
            let summary = builder
                .compress(session, model.clone(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            assert_eq!((summary.start, summary.end), (4, 11));
            session.summaries.push(summary);
            let assistant_tokens =
                model.input_tokens(&session.messages[..1], &[]).unwrap();
            assert!(assistant_tokens >= target);
            assert!(assistant_tokens > builder.budget().unwrap());
            let (projected, tokens) = builder
                .build(session, "system", "", &[], model.as_ref())
                .unwrap();
            assert!(tokens <= builder.budget().unwrap());
            assert!(projected.iter().any(|message| {
                message.content.contains("历史助手消息摘录")
                    && message.content.contains("source_message=0")
            }));
            let tool = projected.iter().find(|m| m.role == "tool").unwrap();
            assert_eq!(tool.call_id.as_deref(), Some("prefix-call"));
            let preview: serde_json::Value =
                serde_json::from_str(&tool.content).unwrap();
            assert_eq!(preview["source_message"], 2);
            assert!(projected.iter().any(|message| {
                message.calls.iter().any(|call| call.id == "prefix-call")
            }));
            assert_eq!(
                serde_json::to_string(&session.messages).unwrap(),
                original
            );

            // 从无摘要状态启动真实 Worker，验证自动压缩发布与落盘原文。
            session.summaries.clear();
            let (_, pressure_tokens) = builder
                .build(
                    session,
                    &config.roles[1].system_prompt,
                    "",
                    &[],
                    model.as_ref(),
                )
                .unwrap();
            assert!(pressure_tokens > builder.budget().unwrap() * 4 / 5);
            assert!(pressure_tokens <= builder.budget().unwrap());
            let client = start(
                config,
                BTreeMap::from([("test".into(), model)]),
                Tools::default(),
                journal,
                snapshot,
            )
            .unwrap()
            .client;
            let turn = client
                .command(Command::SendMessage {
                    agent: 1,
                    text: "prefix budget\nkeep sources".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let finished = wait_for(&client, Some(turn)).await;
            assert_eq!(requests.borrow().len(), 3);
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(finished.sessions[&2].summaries.len(), 1);
            let published = &finished.sessions[&2].summaries[0];
            // Worker 追加轮次 user 消息后，闭合后缀末端随之推进一条。
            assert_eq!((published.start, published.end), (4, 12));
            let captured = requests.borrow().clone();
            assert_eq!(captured.len(), 3);
            for request in &captured[..2] {
                let system =
                    request["messages"][0]["content"].as_str().unwrap();
                assert!(!system.contains("# 公共运行规范"));
                assert!(!system.contains("只读审查，保留来源与原文"));
            }
            assert!(captured.iter().all(|request| {
                !request["messages"]
                    .to_string()
                    .contains("DELETED_COMPRESSION_SECRET")
            }));
            assert!(
                captured[0]["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("[message 4]")
            );
            assert!(
                captured[1]["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("Summarize historical DATA")
            );
            assert!(
                captured[2]["messages"]
                    .to_string()
                    .contains("source_message=0")
            );
            let sent = captured[2]["messages"].as_array().unwrap();
            let tool_index = sent
                .iter()
                .position(|message| message["role"] == "tool")
                .unwrap();
            assert_eq!(sent[tool_index]["tool_call_id"], "prefix-call");
            assert_eq!(
                sent[tool_index - 1]["tool_calls"][0]["id"],
                "prefix-call"
            );
            let preview: serde_json::Value = serde_json::from_str(
                sent[tool_index]["content"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(preview["source_message"], 2);
            client.shutdown().await.unwrap();
            drop(client);
            let (_, restored) = Journal::open(&path).unwrap();
            let restored = &restored.sessions[&2];
            assert_eq!(
                serde_json::to_string(&restored.messages[..original_len])
                    .unwrap(),
                original
            );
            assert_eq!(restored.recovery.deleted_sources, vec![deleted]);
        })
        .await;
}

#[tokio::test]
async fn deleted_tool_group_is_excluded_atomically_and_empty_range_never_generates()
 {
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
                session.recovery.deleted_sources.push(
                    session.recovery.sources[deleted_ordinal].reference.message,
                );
                let original =
                    serde_json::to_string(&session.messages).unwrap();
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
                let mut plan =
                    HistorianPlan::closed(session.clone(), vec![1000]);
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
                    let body =
                        serde_json::to_string(&request.messages).unwrap();
                    !body.contains("GROUP_ARGUMENT_SENTINEL")
                        && !body.contains("GROUP_RESULT_SENTINEL")
                        && body.contains("[message 3]")
                }));
                assert_eq!(
                    serde_json::to_string(&session.messages).unwrap(),
                    original
                );

                // 空范围不能发出请求，也不能推进发布范围。
                plan.session
                    .recovery
                    .deleted_sources
                    .push(plan.session.recovery.sources[7].reference.message);
                assert_eq!(plan.validate(), Err(RecoveryError::SourceDeleted));
                let count = requests.borrow().len();
                assert!(
                    builder
                        .compress(
                            &plan.session,
                            model.clone(),
                            CancellationToken::new()
                        )
                        .await
                        .unwrap()
                        .is_none()
                );
                let result = generate_compartments(
                    plan,
                    builder,
                    model,
                    CancellationToken::new(),
                )
                .await;
                assert!(matches!(result,
                    Err(Error::Protocol(error)) if error == "SourceDeleted"));
                assert_eq!(requests.borrow().len(), count);
            }
        })
        .await;
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
