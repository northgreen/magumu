//! 通过真实 Worker 和受管 Policy 验证限域目录、原文分页和墓碑。
use magumu_agent::*;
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
    let root = tempfile::tempdir().unwrap();
    let mut config = Config::demo();
    config.context_limit = 100_000;
    config.agent.roles[1].tools = vec![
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
        seed(root.path(), deleted),
    )
    .unwrap();
    let task = client
        .command(Command::CreateTask {
            title: "专项验收".into(),
            acceptance: "证据".into(),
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
    let snapshot = wait(&client, task).await;
    client.shutdown().await.unwrap();
    snapshot
}

async fn wait(client: &Client, task: Id) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if matches!(
                snapshot.tasks[&task].state,
                TaskState::AwaitingReview | TaskState::Failed
            ) {
                assert_eq!(
                    snapshot.tasks[&task].state,
                    TaskState::AwaitingReview,
                    "{:?}",
                    snapshot.tasks[&task].error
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
    let decoded: Value = serde_json::from_str(body["text"].as_str().unwrap()).unwrap();
    assert_eq!(decoded, *output(&snapshot, "catalog"));
    let error = output(&snapshot, "error");
    assert_eq!(error["metadata"]["error_kind"], "InvalidArguments");
    let decoded: Error = serde_json::from_str(error["text"].as_str().unwrap()).unwrap();
    assert!(matches!(decoded, Error::InvalidArguments(_)));
}
