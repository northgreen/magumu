//! 真实回环HTTP + 独立SQLite + Journal重启，不以脚本模型代替生产接线。
use magumu_context::{ProjectIdentityExt, RecoveryStateExt};
use magumu_run_controller::knowledge::{KnowledgeBackground, KnowledgeRuntime};
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, path::Path, rc::Rc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Requests = Rc<RefCell<Vec<Value>>>;

#[test]
fn source_bridge_is_lossless_for_large_ids_unicode_parts_and_reused_calls() {
    let runtime = runtime(Path::new(":memory:"));
    let source = SourceRef {
        project: ProjectIdentity {
            id: "项目/worktree:稳定会话".into(),
        },
        session: u64::MAX,
        message: u64::MAX - 1,
        part: SourcePart::Call { slot: 2 },
        call: Some(SourceCall {
            owner: u64::MAX - 2,
            slot: 2,
            provider_id: "reused-call-id".into(),
        }),
        digest: u64::MAX,
    };
    let reference = runtime.source(&source).unwrap();
    assert_eq!(runtime.agent_source(&reference).unwrap(), source);
    let mut stale = reference;
    stale.revision = 2;
    assert!(matches!(
        runtime.agent_source(&stale),
        Err(Error::PermissionDenied(_))
    ));
    assert_ne!(
        ProjectIdentity::session_workspace(Path::new("/tmp")),
        ProjectIdentity::session_workspace(Path::new("/tmp"))
    );
}
async fn read_request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    let (end, length) = loop {
        let mut part = [0; 4096];
        let count = socket.read(&mut part).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&part[..count]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let length: usize = header
                .lines()
                .find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap();
            break (end + 4, length);
        }
    };
    while bytes.len() < end + length {
        let mut part = [0; 4096];
        let count = socket.read(&mut part).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&part[..count]);
    }
    serde_json::from_slice(&bytes[end..end + length]).unwrap()
}
async fn respond(
    socket: &mut tokio::net::TcpStream,
    delta: Value,
    tools: bool,
) {
    let frame = json!({"choices":[{"delta":delta,
        "finish_reason":if tools { "tool_calls" } else { "stop" }}],
        "usage":{"prompt_tokens":90,"completion_tokens":10}});
    let body = format!("data: {frame}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}
fn tool(name: &str, args: Value) -> Value {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    json!({"tool_calls":[{"index":0,"id":format!("{name}-{id}"),"type":"function",
        "function":{"name":name,"arguments":args.to_string()}}]})
}
async fn endpoint(
    replies: Vec<(Value, bool)>,
) -> (String, Requests, tokio::task::JoinHandle<()>) {
    endpoint_with_hook(replies, |_| {}).await
}
/// 在模型消费请求后、发出下一调用前执行外部变更，检验冻结视图的版本边界。
async fn endpoint_with_hook(
    replies: Vec<(Value, bool)>,
    mut observed: impl FnMut(usize) + 'static,
) -> (String, Requests, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let requests = Rc::new(RefCell::new(Vec::new()));
    let captured = requests.clone();
    let task = tokio::task::spawn_local(async move {
        for (index, (delta, tools)) in replies.into_iter().enumerate() {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            captured.borrow_mut().push(request);
            observed(index);
            respond(&mut socket, delta, tools).await;
        }
    });
    (endpoint, requests, task)
}
fn config() -> AgentSettings {
    let mut config = AgentSettings::demo();
    config.context_limit = 100_000;
    config.roles[0].confirm_write = false;
    config.max_per_model = Some(1);
    config
}
fn http(endpoint: &str) -> Models {
    let model = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: endpoint.into(),
        model: "local".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)])
}
fn runtime(path: &Path) -> KnowledgeRuntime {
    KnowledgeRuntime::open(
        path,
        magumu_knowledge::ProjectIdentity {
            repository: "synthetic-repository".into(),
            scope: "repository".into(),
        },
    )
    .unwrap()
}
fn seed(root: &Path) -> Snapshot {
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Snapshot::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "knowledge-fixture".into(),
            role: "implementer".into(),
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
        messages: vec![
            Message::text("user", "跨会话证据🙂PRIVATE_SENTINEL"),
            Message::text("assistant", "recent ".repeat(4000)),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: "stable-incarnation".into(),
            },
            next_message: 900,
            ..Default::default()
        },
    };
    synchronize(&mut session).unwrap();
    session
        .recovery
        .reduce(
            &session.messages,
            session.recovery.sources[0].reference.clone(),
            0,
        )
        .unwrap();
    snapshot.sessions.insert(2, session);
    snapshot
}
async fn send_turn(client: &Client) -> Id {
    client
        .command(Command::SendMessage {
            agent: 1,
            text: "验证知识接线\n可观测真实HTTP".into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}
async fn complete(client: &Client, turn: Id) -> Snapshot {
    // 多轮真实HTTP、Journal持久化及组件Scope清理共用整场超时。
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            assert_ne!(
                snapshot.turns[&turn].execution.state,
                TaskState::Failed,
                "{:?}",
                snapshot.turns[&turn].execution.error
            );
            if snapshot.turns[&turn].execution.state == TaskState::Completed {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}
async fn boot(
    config: AgentSettings,
    endpoint: &str,
    knowledge: KnowledgeRuntime,
    journal: Journal,
    snapshot: Snapshot,
) -> Client {
    boot_runtime(config, endpoint, knowledge, journal, snapshot)
        .await
        .public_client()
}

async fn boot_runtime(
    config: AgentSettings,
    endpoint: &str,
    knowledge: KnowledgeRuntime,
    journal: Journal,
    snapshot: Snapshot,
) -> ActorClient {
    let app = Application::new();
    app.start().await.unwrap();
    start_with_knowledge(
        app,
        config,
        http(endpoint),
        Tools::default(),
        journal,
        snapshot,
        knowledge,
    )
    .unwrap()
    .runtime
}

#[tokio::test]
async fn pending_knowledge_write_rechecks_live_role_before_mutation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for name in ["ctx_memory", "ctx_note"] {
                let root = tempfile::tempdir().unwrap();
                let knowledge = runtime(&root.path().join("knowledge.sqlite3"));
                let journal_path = root.path().join("journal.jsonl");
                let (journal, _) = Journal::open(&journal_path).unwrap();
                let (url, requests, server) = endpoint(vec![
                    (
                        tool(name, json!({"action":"write", "content":"MUST_NOT_COMMIT"})),
                        true,
                    ),
                    (json!({"content":"write was rejected"}), false),
                    (tool(name, json!({"action":"read"})), true),
                    (json!({"content":"nothing was committed"}), false),
                ])
                .await;
                let mut configuration = config();
                configuration.roles[0].confirm_write = true;
                let client = boot(configuration, &url, knowledge, journal, seed(root.path())).await;
                let task = send_turn(&client).await;
                // 等真实人工批准进入队列，然后在批准前撤去写权限。
                let interaction = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    let mut events = client.subscribe();
                    loop {
                        let snapshot = client.snapshot().await.unwrap();
                        if let Some(interaction) = snapshot
                            .interactions
                            .values()
                            .find(|item| item.answer.is_none() && !item.expired)
                        {
                            break interaction.id;
                        }
                        events.recv().await.unwrap();
                    }
                })
                .await
                .unwrap();
                let mut role = client.snapshot().await.unwrap().roles["implementer"].clone();
                role.write = false;
                client.command(Command::UpdateRole(role)).await.unwrap();
                let late_approval = client
                    .command(Command::Answer {
                        interaction,
                        answer: "allow".into(),
                    })
                    .await;
                assert!(matches!(
                    late_approval,
                    Err(Error::InvalidTransition(reason)) if reason == "interaction expired"
                ));
                let rejected = complete(&client, task).await;
                assert!(rejected.tools.iter().any(|execution| {
                    execution.name == name
                        && matches!(
                            &execution.error,
                            Some(Error::PermissionRejected(permission::PermissionDenied {
                                kind: permission::DenialKind::HardBoundary,
                                ..
                            }))
                        )
                }));
                // 读取仍可执行，实际SQLite中没有被批准等待竞态偷写的条目。
                let task = send_turn(&client).await;
                let result = complete(&client, task).await;
                let read = result
                    .tools
                    .iter()
                    .find(|execution| execution.arguments["action"] == "read")
                    .unwrap();
                assert!(read.error.is_none());
                assert_eq!(read.output.as_ref().unwrap()["entries"], json!([]));
                server.await.unwrap();
                assert_eq!(requests.borrow().len(), 4);
                client.shutdown().await.unwrap();
                client.application().shutdown().await.unwrap();
                drop(client);
                let (_, restored) = Journal::open(&journal_path).unwrap();
                assert!(restored.tools.iter().any(|execution| {
                    matches!(
                        &execution.error,
                        Some(Error::PermissionRejected(permission::PermissionDenied {
                            kind: permission::DenialKind::HardBoundary,
                            ..
                        }))
                    )
                }));
            }
        })
        .await;
}

#[tokio::test]
async fn consecutive_production_searches_exclude_frozen_visible_entry_ids() {
    production_visibility(false).await;
}

#[tokio::test]
async fn production_get_freezes_ids_until_revision_change_and_projection_reclamation()
 {
    production_visibility(true).await;
}

async fn production_visibility(first_get: bool) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let knowledge = runtime(&root.path().join("knowledge.sqlite3"));
            let journal_path = root.path().join("journal.jsonl");
            let snapshot = seed(root.path());
            let source = knowledge
                .source(&snapshot.sessions[&2].recovery.sources[0].reference)
                .unwrap();
            let (url, _, server) = endpoint(vec![
                (
                    tool(
                        "ctx_note",
                        json!({
                            "action": "write",
                            "content": "shared needle note",
                            "sources": [source],
                        }),
                    ),
                    true,
                ),
                (
                    tool(
                        "ctx_memory",
                        json!({
                            "action": "write",
                            "content": "shared needle memory",
                            "sources": [source],
                        }),
                    ),
                    true,
                ),
                (json!({"content":"seeded"}), false),
            ])
            .await;
            let (journal, _) = Journal::open(&journal_path).unwrap();
            let client = boot(config(), &url, knowledge.clone(), journal, snapshot).await;
            let task = send_turn(&client).await;
            complete(&client, task).await;
            server.await.unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
            drop(client);

            // 新会话不继承工具结果可见性，旧会话note仍不能占候选名额。
            let (journal, mut snapshot) = Journal::open(&journal_path).unwrap();
            snapshot.next_id = 50;
            snapshot.agents.get_mut(&1).unwrap().session = 50;
            snapshot.sessions.insert(
                50,
                Session {
                    id: 50,
                    messages: vec![],
                    summaries: vec![],
                    context_tokens: 0,
                    context_revision: 0,
                    recovery: Default::default(),
                },
            );
            let query = json!({
                "query": "shared needle",
                "sources": ["memory"],
                "limit": 1,
            });
            let external = knowledge.clone();
            let principal = format!("{}:1:51", ProjectIdentity::workspace(root.path()).id);
            // 旧search/get及新revision的search结果都需回收，不能只隐藏最后一次命中。
            let reductions = [5, 9, 11]
                .into_iter()
                .enumerate()
                .map(|(index, message)| {
                    json!({
                        "index": index,
                        "id": format!("reduce-{message}"),
                        "type": "function",
                        "function": {
                            "name": "ctx_reduce",
                            "arguments": json!({"message": message}).to_string(),
                        },
                    })
                })
                .collect::<Vec<_>>();
            let (url, requests, server) = endpoint_with_hook(
                vec![
                    (
                        tool(
                            "ctx_search",
                            json!({
                                "query": "shared needle",
                                "sources": ["note"],
                                "limit": 1,
                            }),
                        ),
                        true,
                    ),
                    (
                        if first_get {
                            tool("ctx_memory", json!({"action":"get", "id":2}))
                        } else {
                            tool("ctx_search", query.clone())
                        },
                        true,
                    ),
                    (tool("ctx_search", query.clone()), true),
                    (tool("ctx_memory", json!({"action":"get", "id":2})), true),
                    (tool("ctx_search", query.clone()), true),
                    (tool("ctx_search", query.clone()), true),
                    (
                        json!({
                            "content": "padding ".repeat(1000),
                            "tool_calls": reductions,
                        }),
                        true,
                    ),
                    (tool("ctx_search", query.clone()), true),
                    (json!({"content":"checked"}), false),
                ],
                move |index| {
                    if index == 4 {
                        let old = external.store.get(&principal, 2).unwrap();
                        external
                            .store
                            .update(
                                &principal,
                                old.id,
                                old.revision,
                                magumu_knowledge::Draft {
                                    kind: old.kind,
                                    content: "shared needle revised memory".into(),
                                    sources: old.sources,
                                },
                            )
                            .unwrap();
                    }
                },
            )
            .await;
            let mut search_config = config();
            // 回收保护随预算计算；小预算让旧结果退出保护而不制造巨量Journal。
            search_config.context_limit = 50_000;
            // 本场景只测知识消费和回收；固定目录避免无关工具 Schema
            // 将 padding 推过硬预算，提前触发 BudgetPressure 重建。
            search_config.roles[0].tools = ["ctx_search", "ctx_memory", "ctx_reduce"]
                .map(str::to_owned)
                .into();
            let client = boot(
                search_config.clone(),
                &url,
                knowledge.clone(),
                journal,
                snapshot,
            )
            .await;
            let task = send_turn(&client).await;
            let snapshot = complete(&client, task).await;
            server.await.unwrap();
            // 回收前的真实模型请求保留六个完整结果；回收后只读最新搜索结果。
            let outputs = requests.borrow()[6]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message["role"] == "tool")
                .map(|message| {
                    let content = message["content"].as_str().unwrap();
                    let content = if content.starts_with("[source ") {
                        content.split_once('\n').unwrap().1
                    } else {
                        content
                    };
                    serde_json::from_str::<Value>(content).unwrap()["result"].clone()
                })
                .collect::<Vec<_>>();
            assert_eq!(outputs.len(), 6);
            assert_eq!(outputs[0]["entries"], json!([]));
            if first_get {
                assert_eq!(outputs[1]["entry"]["id"], 2);
                assert_eq!(outputs[1]["entry"]["content"], "shared needle memory");
            } else {
                assert_eq!(outputs[1]["entries"][0]["content"], "shared needle memory");
                assert_eq!(outputs[1]["entries"].as_array().unwrap().len(), 1);
            }
            assert_eq!(outputs[2]["entries"], json!([]));
            assert_eq!(outputs[3]["entry"]["id"], 2);
            assert_eq!(outputs[3]["entry"]["revision"], 1);
            assert_eq!(outputs[4]["entries"][0]["revision"], 2);
            assert_eq!(
                outputs[4]["entries"][0]["content"],
                "shared needle revised memory"
            );
            assert_eq!(outputs[5]["entries"], json!([]));
            let recovered = requests.borrow().last().unwrap()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|message| message["role"] == "tool")
                .unwrap()["content"]
                .as_str()
                .unwrap()
                .to_owned();
            let recovered = recovered.split_once('\n').unwrap().1;
            let recovered: Value = serde_json::from_str(recovered).unwrap();
            assert_eq!(
                recovered["result"]["entries"],
                json!([]),
                "缓存窗口内未回收的记录仍在可见集合，不能重复返回；物化={:?}，回收={:?}",
                snapshot.sessions[&50]
                    .recovery
                    .materialized
                    .as_ref()
                    .map(|view| view.reason),
                snapshot.sessions[&50].recovery.stats,
            );
            let session = &snapshot.sessions[&50];
            for message in [5, 9, 11] {
                assert!(!session.recovery.hidden(message));
            }
            assert!(snapshot.tools.iter().all(|tool| tool.error.is_none()));
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
            drop(client);
            let snapshot = knowledge_after_idle(
                &journal_path,
                search_config,
                knowledge,
                query,
                outputs[4]["entries"].clone(),
            )
            .await;
            for message in [5, 9, 11] {
                assert!(snapshot.sessions[&50].recovery.hidden(message));
            }
        })
        .await;
}

/// 在合法空闲重建边界回收旧结果，再验证同一revision可以重新命中。
async fn knowledge_after_idle(
    path: &std::path::Path,
    configuration: AgentSettings,
    knowledge: KnowledgeRuntime,
    query: Value,
    expected: Value,
) -> Snapshot {
    let (journal, mut snapshot) = Journal::open(path).unwrap();
    snapshot
        .sessions
        .get_mut(&50)
        .unwrap()
        .recovery
        .materialized
        .as_mut()
        .unwrap()
        .last_used_ms = 0;
    let (url, requests, server) = endpoint(vec![
        (tool("ctx_search", query), true),
        (json!({"content":"idle refresh checked"}), false),
    ])
    .await;
    let client = boot(configuration, &url, knowledge, journal, snapshot).await;
    let task = send_turn(&client).await;
    let snapshot = complete(&client, task).await;
    server.await.unwrap();
    let last = requests.borrow().last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    let payload = last
        .strip_prefix("[source ")
        .and_then(|_| last.split_once('\n').map(|(_, body)| body))
        .unwrap_or(&last);
    let value: Value = serde_json::from_str(payload).unwrap();
    assert_eq!(value["result"]["entries"], expected);
    client.shutdown().await.unwrap();
    client.application().shutdown().await.unwrap();
    snapshot
}

#[tokio::test]
async fn sqlite_tools_cross_session_restart_exact_pages_revocation_and_forgetting()
 {
    async fn scenario() {
        // 准备：真实文件Journal与独立SQLite；来源号故意与ordinal不同。
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("knowledge.sqlite3");
        let journal_path = root.path().join("history.jsonl");
        let knowledge = runtime(&database);
        let snapshot = seed(root.path());
        let original = snapshot.sessions[&2].messages[0].clone();
        let source = knowledge
            .source(&snapshot.sessions[&2].recovery.sources[0].reference)
            .unwrap();
        let private_source = knowledge
            .source(&snapshot.sessions[&2].recovery.sources[1].reference)
            .unwrap();
        assert_eq!(
            knowledge.agent_source(&source).unwrap(),
            snapshot.sessions[&2].recovery.sources[0].reference
        );
        let (url, _, server) = endpoint(vec![
            (
                tool(
                    "ctx_memory",
                    json!({
                        "action": "write",
                        "content": "持久知识证据",
                        "category": "Architecture",
                        "sources": [source]
                    }),
                ),
                true,
            ),
            (
                tool(
                    "ctx_note",
                    json!({
                        "action": "write",
                        "content": "待办证据",
                        "sources": [source]
                    }),
                ),
                true,
            ),
            (json!({"content": "第一会话完成"}), false),
        ])
        .await;
        let (journal, _) = Journal::open(&journal_path).unwrap();
        let client =
            boot(config(), &url, knowledge.clone(), journal, snapshot).await;
        let task = send_turn(&client).await;
        let snapshot = complete(&client, task).await;
        assert_eq!(snapshot.tools.len(), 2);
        for tool in &snapshot.tools {
            assert!(tool.error.is_none(), "{:?}", tool.error);
        }
        assert!(snapshot.sessions[&2].recovery.operations.iter().any(
            |operation| matches!(
                operation.status,
                ProjectionStatus::Applied { .. }
            )
        ));
        server.await.unwrap();
        client.shutdown().await.unwrap();
        client.application().shutdown().await.unwrap();
        drop(client);
        drop(knowledge);
        // 触发：Journal重启并切换到新的Session，SQLite保留原会话来源和稳定ID。
        let knowledge = runtime(&database);
        let (journal, mut recovered) = Journal::open(&journal_path).unwrap();
        recovered.next_id = 50;
        recovered.agents.get_mut(&1).unwrap().session = 50;
        let peer = root.path().join("peer-worktree");
        std::fs::create_dir(&peer).unwrap();
        // 原文分页只在原工作区验证；共享事实不授予peer任意证据原文。
        recovered.agents.get_mut(&1).unwrap().role = "reviewer".into();
        recovered.sessions.insert(
            50,
            Session {
                id: 50,
                messages: vec![],
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
                recovery: Default::default(),
            },
        );
        let (url, requests, server) = endpoint(vec![
            (
                tool("ctx_search", json!({"query":"PRIVATE_SENTINEL"})),
                true,
            ),
            (tool("ctx_note", json!({"action":"read"})), true),
            (tool("ctx_memory", json!({"action":"get","id":1})), true),
            (
                tool("ctx_expand", json!({"source":source,"offset":0,"limit":7})),
                true,
            ),
            (
                tool(
                    "ctx_expand",
                    json!({"source":source,"offset":7,"limit":8192}),
                ),
                true,
            ),
            (
                tool(
                    "ctx_expand",
                    json!({"source":source,"part":"content","offset":0,"limit":5}),
                ),
                true,
            ),
            (
                tool(
                    "ctx_expand",
                    json!({"source":source,"message_limit":2,"offset":0,"limit":8192}),
                ),
                true,
            ),
            (
                tool(
                    "ctx_memory",
                    json!({
                        "action":"write", "content":"UNAUTHORIZED", "sources":[source]
                    }),
                ),
                true,
            ),
            (
                tool(
                    "ctx_memory",
                    json!({
                        "action":"get", "id":1, "principal":"maintenance"
                    }),
                ),
                true,
            ),
            (json!({"content":"重启恢复完成"}), false),
        ])
        .await;
        // 默认reviewer白名单可读取知识，写入仍由实时action权限拒绝。
        let readonly = config();
        let client =
            boot(readonly, &url, knowledge.clone(), journal, recovered).await;
        let task = send_turn(&client).await;
        let snapshot = complete(&client, task).await;
        let results = snapshot
            .tools
            .iter()
            .filter(|tool| {
                Some(&tool.run)
                    == snapshot.execution(task).unwrap().attempts.last()
            })
            .filter_map(|tool| tool.output.as_ref())
            .collect::<Vec<_>>();
        assert!(
            results[0]["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|hit| hit["source"] == json!(source)),
            "{:#?}",
            results[0]
        );
        assert!(
            results[1]["entries"].as_array().unwrap().is_empty(),
            "工作树意图不共享"
        );
        assert_eq!(results[2]["entry"]["content"], "持久知识证据");
        let combined = format!(
            "{}{}",
            results[3]["text"].as_str().unwrap(),
            results[4]["text"].as_str().unwrap()
        );
        assert_eq!(
            serde_json::from_str::<Message>(&combined).unwrap().content,
            original.content
        );
        assert!(
            requests.borrow()[5]["messages"]
                .to_string()
                .contains("PRIVATE_SENTINEL")
        );
        assert_eq!(
            results[5]["text"],
            original.content.chars().take(5).collect::<String>()
        );
        assert!(snapshot.tools.iter().any(|tool| {
            tool.arguments["message_limit"] == 2 && tool.error.is_none()
        }));
        assert!(snapshot.tools.iter().any(|tool| {
            tool.arguments["content"] == "UNAUTHORIZED"
                && matches!(
                    &tool.error,
                    Some(Error::PermissionRejected(
                        permission::PermissionDenied {
                            kind: permission::DenialKind::HardBoundary,
                            ..
                        }
                    ))
                )
        }));
        assert!(snapshot.tools.iter().any(|tool| {
            tool.arguments["principal"] == "maintenance"
                && matches!(tool.error, Some(Error::InvalidArguments(_)))
        }));
        let peer_principal =
            format!("{}:1:{task}", ProjectIdentity::workspace(&peer).id);
        assert_eq!(
            knowledge
                .store
                .original(&peer_principal, &private_source)
                .unwrap_err(),
            magumu_knowledge::Error::Denied
        );
        let principal =
            format!("{}:1:{task}", ProjectIdentity::workspace(root.path()).id);
        let facts_principal = format!("{principal}:facts");
        assert_eq!(
            knowledge.store.get(&facts_principal, 1).unwrap().content,
            "持久知识证据"
        );
        // 实时撤权同时阻断preview和全文；恢复角色后再次授权。
        let mut role = snapshot.roles["reviewer"].clone();
        let granted = role.clone();
        role.tools.retain(|name| !name.starts_with("ctx_"));
        client.command(Command::UpdateRole(role)).await.unwrap();
        assert_eq!(
            knowledge.store.get(&facts_principal, 1),
            Err(magumu_knowledge::Error::Denied)
        );
        assert_eq!(
            knowledge.store.original(&principal, &source).unwrap_err(),
            magumu_knowledge::Error::Denied
        );
        client.command(Command::UpdateRole(granted)).await.unwrap();
        assert!(knowledge.store.original(&principal, &source).is_ok());
        knowledge.forget_source(&source).unwrap();
        assert_eq!(
            knowledge.store.get(&facts_principal, 1),
            Err(magumu_knowledge::Error::NotFound)
        );
        assert_eq!(
            knowledge.store.original(&principal, &source).unwrap_err(),
            magumu_knowledge::Error::DeletedSource
        );
        assert!(
            knowledge
                .store
                .search_originals(&principal, "PRIVATE_SENTINEL", 10)
                .unwrap()
                .is_empty()
        );
        server.await.unwrap();
        client.shutdown().await.unwrap();
        client.application().shutdown().await.unwrap();
        let reopened = runtime(&database);
        assert!(reopened.store.source_deleted(&source).unwrap());
    }
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

#[tokio::test]
async fn disabled_background_has_zero_http_and_strict_config_is_checked() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            );
            let knowledge = runtime(&root.path().join("db"));
            let client = boot_runtime(
                config(),
                &url,
                knowledge.clone(),
                Journal::memory(),
                seed(root.path()),
            )
            .await;
            let background = KnowledgeBackground::start(
                knowledge,
                client.clone(),
                magumu_run_controller::knowledge::KnowledgeSettings::new(
                    Default::default(),
                    &config(),
                ),
                root.path().into(),
            )
            .await
            .unwrap();
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(100),
                    listener.accept()
                )
                .await
                .is_err()
            );
            background.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
            for invalid in [
                json!({"enabled":true}),
                json!({"enabled":false,"schedule_ms":0}),
                json!({"enabled":false,"typo":1}),
                json!({"enabled":false,"lease_ms":1.5}),
            ] {
                let mut value = serde_json::to_value(config()).unwrap();
                value["knowledge"] = invalid;
                assert!(AgentSettings::parse(&value.to_string()).is_err());
            }
        })
        .await;
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
