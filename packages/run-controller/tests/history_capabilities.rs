//! 通过真实 Worker 和受管 Policy 验证限域目录、原文分页和墓碑。
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::time::Duration;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

fn seed(root: &std::path::Path, deleted: bool) -> Snapshot {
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
        messages: vec![Message::text("user", "中文😀\r\n\"原文\"")],
        recovery: RecoveryState::default(),
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
    };
    synchronize(&mut session).unwrap();
    if deleted {
        session
            .recovery
            .deleted_sources
            .push(session.recovery.sources[0].reference.message);
    }
    snapshot.sessions.insert(2, session);
    snapshot
}

async fn exercise(calls: Vec<ToolCall>, deleted: bool) -> Snapshot {
    exercise_seed(calls, deleted, |_| {}).await
}

async fn exercise_seed(
    calls: Vec<ToolCall>,
    deleted: bool,
    prepare: impl FnOnce(&mut Snapshot),
) -> Snapshot {
    let root = tempfile::tempdir().unwrap();
    let mut initial = seed(root.path(), deleted);
    prepare(&mut initial);
    let mut config = AgentSettings::demo();
    config.context_limit = 100_000;
    config.roles[1].tools = vec![
        "history.read".into(),
        "tools.list".into(),
        "tools.capabilities".into(),
        "missing.fixture".into(),
    ];
    let mut steps = calls
        .into_iter()
        .map(|call| Ok(vec![ModelEvent::Call(call), ModelEvent::Finished]))
        .collect::<VecDeque<_>>();
    steps.push_back(Ok(vec![
        ModelEvent::Text("done".into()),
        ModelEvent::Finished,
    ]));
    let model = Rc::new(ScriptedModel(RefCell::new(steps))) as Rc<dyn Model>;
    let client = start(
        config,
        BTreeMap::from([("test".into(), model)]),
        Tools::default(),
        Journal::memory(),
        initial,
    )
    .unwrap()
    .client;
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "专项验收\n证据".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let snapshot = wait(&client, turn).await;
    client.shutdown().await.unwrap();
    snapshot
}

async fn wait(client: &Client, turn: Id) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if matches!(
                snapshot.turns[&turn].execution.state,
                TaskState::Completed | TaskState::Failed
            ) {
                assert_eq!(
                    snapshot.turns[&turn].execution.state,
                    TaskState::Completed,
                    "{:?}",
                    snapshot.turns[&turn].execution.error
                );
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

fn output<'a>(snapshot: &'a Snapshot, id: &str) -> &'a Value {
    let execution = snapshot.tools.iter().find(|entry| entry.id == id).unwrap();
    assert!(execution.error.is_none(), "{:?}", execution.error);
    execution.output.as_ref().unwrap()
}

#[tokio::test]
async fn history_pages_preserve_raw_unicode_crlf_and_message_identity() {
    tokio::task::LocalSet::new()
        .run_until(history_pages())
        .await;
}

async fn history_pages() {
    let snapshot = exercise(
        vec![
            call(
                "first",
                "history.read",
                json!({
                    "run": 4, "message_start": 0, "limit": 3
                }),
            ),
            call(
                "second",
                "history.read",
                json!({
                    "run": 4, "message_start": 0, "offset": 3, "limit": 8192
                }),
            ),
        ],
        false,
    )
    .await;
    let first = output(&snapshot, "first");
    let second = output(&snapshot, "second");
    assert_eq!(first["text"], "中文😀");
    assert_eq!(first["next_offset"], 3);
    assert_eq!(first["complete"], false);
    assert_eq!(second["text"], "\r\n\"原文\"");
    assert_eq!(second["complete"], true);
    assert_eq!(first["version"], second["version"]);
    assert_eq!(first["metadata"]["messages"][0]["ordinal"], 0);
    assert!(first["metadata"]["messages"][0]["source"]["message"].is_u64());
    assert!(first["metadata"]["messages"][0].get("content").is_none());
}

#[tokio::test]
async fn history_deleted_source_keeps_typed_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let snapshot = exercise(
                vec![call(
                    "deleted",
                    "history.read",
                    json!({
                        "run": 4, "message_start": 0
                    }),
                )],
                true,
            )
            .await;
            let error = snapshot
                .tools
                .iter()
                .find(|entry| entry.id == "deleted")
                .unwrap()
                .error
                .as_ref()
                .unwrap();
            assert!(
                matches!(
                    error,
                    Error::Knowledge(magumu_knowledge::Error::DeletedSource)
                ),
                "{error:?}"
            );
        })
        .await;
}

#[tokio::test]
async fn catalog_and_explanations_are_subject_scoped() {
    tokio::task::LocalSet::new()
        .run_until(catalog_scope())
        .await;
}

async fn catalog_scope() {
    let snapshot = exercise(
        vec![
            call("catalog", "tools.list", json!({})),
            call(
                "missing",
                "tools.capabilities",
                json!({"tool": "missing.fixture"}),
            ),
            call("outside", "tools.capabilities", json!({"tool": "fs.read"})),
        ],
        false,
    )
    .await;
    let directory = output(&snapshot, "catalog");
    assert_eq!(directory["kind"], "tool_catalog");
    assert_eq!(directory["scope"]["agent"], 1);
    assert!(directory.get("components").is_none());
    let names = directory["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(names.contains(&"tools.list"));
    assert!(!names.contains(&"component.list"));
    assert!(!names.contains(&"fs.read"));
    assert_eq!(
        output(&snapshot, "missing")["entries"][0]["status"],
        "component_missing"
    );
    let outside = output(&snapshot, "outside");
    assert_eq!(outside["entries"][0]["status"], "role_whitelist");
    assert!(outside.get("agents").is_none());
    assert_eq!(outside["scope"], "current_subject_tools_only");
}

#[tokio::test]
async fn audit_output_and_error_keep_run_call_and_single_json_layer() {
    tokio::task::LocalSet::new().run_until(audit_parts()).await;
}

async fn audit_parts() {
    let snapshot = exercise(
        vec![
            call("catalog", "tools.list", json!({})),
            call(
                "body",
                "history.read",
                json!({
                    "run": 4, "call": "catalog", "part": "output", "limit": 8192
                }),
            ),
            call(
                "self-read",
                "history.read",
                json!({"run": 4, "call": "self-read"}),
            ),
            call("bad", "tools.capabilities", json!({"arguments": {}})),
            call(
                "error",
                "history.read",
                json!({
                    "run": 4, "call": "bad", "part": "error", "limit": 8192
                }),
            ),
        ],
        false,
    )
    .await;
    let body = output(&snapshot, "body");
    assert_eq!(body["metadata"]["run"], 4);
    assert_eq!(body["metadata"]["call"], "catalog");
    assert_eq!(body["complete"], true);
    let decoded: Value =
        serde_json::from_str(body["text"].as_str().unwrap()).unwrap();
    assert_eq!(decoded, *output(&snapshot, "catalog"));
    let self_read = snapshot
        .tools
        .iter()
        .find(|tool| tool.id == "self-read")
        .unwrap();
    assert!(matches!(self_read.error, Some(Error::PermissionDenied(_))));
    assert!(self_read.output.is_none());
    let error = output(&snapshot, "error");
    assert_eq!(error["metadata"]["error_kind"], "InvalidArguments");
    let decoded: Error =
        serde_json::from_str(error["text"].as_str().unwrap()).unwrap();
    assert!(matches!(decoded, Error::InvalidArguments(_)));
}

/// 遗留审计有正文但没有 Run 消息；未知归属消息也不能证明该审计来源。
fn orphan_audit(snapshot: &mut Snapshot, foreign: bool) {
    let owner = if foreign { 9 } else { 1 };
    if foreign {
        let mut agent = snapshot.agents[&1].clone();
        agent.id = owner;
        agent.session = 10;
        snapshot.agents.insert(owner, agent);
        let mut session = snapshot.sessions[&2].clone();
        session.id = 10;
        session.recovery = RecoveryState::default();
        synchronize(&mut session).unwrap();
        snapshot.sessions.insert(10, session);
    }
    snapshot.runs.insert(
        19,
        Run {
            id: 19,
            agent: owner,
            // SendMessage 的真实轮次 ID；同主体关系仍须消息来源证据。
            task: 3,
            subject: ExecutionSubject::ConversationTurn(3),
            lease: 0,
            state: RunState::Completed,
            prompt: String::new(),
            tools: vec![],
            text: String::new(),
            error: None,
            steps: 1,
            input_tokens: 0,
            output_tokens: 0,
            requests: vec![],
        },
    );
    snapshot.tools.push(ToolExecution {
        tool_session: None,
        tool_generation: 0,
        approval: None,
        id: "orphan".into(),
        run: 19,
        agent: owner,
        name: "tools.list".into(),
        arguments: json!({}),
        state: "completed".into(),
        output: Some(json!("secret")),
        error: None,
        progress: String::new(),
        started_ms: 0,
        finished_ms: Some(1),
    });
}

#[tokio::test]
async fn history_orphan_audit_denies_same_agent_and_cross_agent_task() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for foreign in [false, true] {
                let snapshot = exercise_seed(
                    vec![call(
                        "read_orphan",
                        "history.read",
                        json!({"run": 19, "call": "orphan"}),
                    )],
                    false,
                    |snapshot| orphan_audit(snapshot, foreign),
                )
                .await;
                let execution = snapshot
                    .tools
                    .iter()
                    .find(|entry| entry.id == "read_orphan")
                    .unwrap();
                assert!(matches!(
                    execution.error,
                    Some(Error::PermissionDenied(_))
                ));
                assert!(execution.output.is_none());
            }
        })
        .await;
}

/// 完整工具弧公开之前，单条带 Run 的用户消息也不能释放审计正文。
fn audit_sources(snapshot: &mut Snapshot, paired: bool, deleted: bool) {
    orphan_audit(snapshot, false);
    let session = snapshot.sessions.get_mut(&2).unwrap();
    let mut user = Message::text("user", "request");
    user.run = Some(19);
    session.messages.push(user);
    if paired {
        let mut owner = Message::text("assistant", "");
        owner.run = Some(19);
        owner.calls.push(call("orphan", "tools.list", json!({})));
        session.messages.push(owner);
        let mut result = Message::text("tool", "secret");
        result.run = Some(19);
        result.call_id = Some("orphan".into());
        session.messages.push(result);
    }
    synchronize(session).unwrap();
    if deleted {
        let source = session.recovery.sources.last().unwrap();
        session
            .recovery
            .deleted_sources
            .push(source.reference.message);
    }
}

#[tokio::test]
async fn history_audit_requires_published_sources_and_checks_tombstones() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (paired, deleted) in [(false, false), (true, true)] {
                let snapshot = exercise_seed(
                    vec![call(
                        "audit_read",
                        "history.read",
                        json!({"run": 19, "call": "orphan"}),
                    )],
                    false,
                    |snapshot| audit_sources(snapshot, paired, deleted),
                )
                .await;
                let execution = snapshot
                    .tools
                    .iter()
                    .find(|entry| entry.id == "audit_read")
                    .unwrap();
                if deleted {
                    assert!(matches!(
                        execution.error,
                        Some(Error::Knowledge(
                            magumu_knowledge::Error::DeletedSource
                        ))
                    ));
                } else {
                    assert!(matches!(
                        execution.error,
                        Some(Error::PermissionDenied(_))
                    ));
                }
                assert!(execution.output.is_none());
            }
        })
        .await;
}

#[tokio::test]
async fn history_published_audit_pages_and_tool_pair_are_recoverable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let snapshot = exercise_seed(
                vec![
                    call(
                        "page1",
                        "history.read",
                        json!({"run": 19, "call": "orphan", "limit": 3}),
                    ),
                    call(
                        "page2",
                        "history.read",
                        json!({"run": 19, "call": "orphan", "offset": 3}),
                    ),
                    call(
                        "pair",
                        "history.read",
                        json!({"run": 19, "message_start": 3}),
                    ),
                ],
                false,
                |snapshot| audit_sources(snapshot, true, false),
            )
            .await;
            assert_eq!(output(&snapshot, "page1")["text"], "sec");
            assert_eq!(output(&snapshot, "page2")["text"], "ret");
            assert_eq!(
                output(&snapshot, "page1")["version"],
                output(&snapshot, "page2")["version"]
            );
            let pair = output(&snapshot, "pair");
            assert_eq!(pair["metadata"]["message_start"], 2);
            assert_eq!(pair["metadata"]["message_end"], 4);
            assert_eq!(pair["text"], "secret");
            assert_eq!(
                pair["metadata"]["messages"][0]["calls"][0]["id"],
                "orphan"
            );
        })
        .await;
}
