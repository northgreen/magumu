//! 原始正文分页、版本冲突和错误字段的独立边界回归。
use super::*;

fn page(text: &str, args: Value) -> Value {
    let result = paginate(
        json!({"run": 19, "call": "read"}),
        vec![],
        "output",
        text,
        &args,
    )
    .unwrap();
    let Authorization::Special(value) = result else {
        panic!("history must produce structured data");
    };
    value
}

#[test]
fn raw_output_json_is_encoded_once_and_version_checked() {
    let text = "中文😀\r\n\"quoted\"";
    assert_eq!(raw_value(Some(&json!(text))).unwrap(), text);
    let object = json!({"text": text, "complete": false});
    let raw = raw_value(Some(&object)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), object);
    let first = page(&raw, json!({"limit": 4}));
    let second = page(
        &raw,
        json!({
            "offset": 4,
            "version": first["version"]
        }),
    );
    assert_eq!(
        format!(
            "{}{}",
            first["text"].as_str().unwrap(),
            second["text"].as_str().unwrap()
        ),
        raw
    );
    assert!(matches!(
        paginate(
            json!({"run": 19, "call": "read"}),
            vec![],
            "output",
            "changed",
            &json!({"version": first["version"]})
        ),
        Err(Error::SourceChanged { .. })
    ));
}

#[test]
fn error_body_preserves_type_and_fields() {
    let error = Error::SourceChanged {
        expected: "before".into(),
        actual: "after".into(),
    };
    let raw = serde_json::to_string(&error).unwrap();
    let result = page(&raw, json!({"limit": 8192}));
    let restored: Error =
        serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
    assert_eq!(restored, error);
}

#[test]
fn legacy_history_selection_prefers_mapping_then_lowest_session() {
    let mut snapshot = Snapshot::default();
    let run = 19;
    let mut message = Message::text("user", "live history");
    message.run = Some(run);
    snapshot.sessions.insert(
        9,
        Session {
            id: 9,
            messages: vec![message],
            recovery: Default::default(),
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );

    assert_eq!(history_session_id(&snapshot, run, 11, Some(7)), 7);
    assert_eq!(history_session_id(&snapshot, run, 11, Some(10)), 9);
    assert_eq!(history_session_id(&snapshot, run, 11, None), 9);
    snapshot.run_sessions.insert(run, 8);
    assert_eq!(history_session_id(&snapshot, run, 11, Some(7)), 8);

    snapshot.run_sessions.clear();
    snapshot.sessions.clear();
    assert_eq!(history_session_id(&snapshot, run, 11, None), 11);
}

#[test]
fn segmented_history_preserves_page_and_version() {
    let segments = ["第一行\r\n", "", "🙂下一行"];
    let metadata = json!({"run": 19, "kind": "messages"});
    let args = json!({"offset": 3, "limit": 4});
    let segmented = paginate_segments(
        metadata.clone(),
        vec![],
        "content",
        segments.into_iter(),
        &args,
    )
    .unwrap();
    let Authorization::Special(segmented) = segmented else {
        panic!("expected structured history")
    };
    // Compare against the legacy digest over a single contiguous buffer.
    let mut legacy = serde_json::to_vec(&metadata).unwrap();
    legacy.extend_from_slice(b"content");
    legacy.extend_from_slice(segments.concat().as_bytes());
    assert_eq!(
        segmented["version"],
        format!("{:x}", Sha256::digest(legacy))
    );
    assert_eq!(segmented["text"], "\r\n🙂下");
    assert_eq!(segmented["next_offset"], 7);
    assert_eq!(segmented["total_chars"], 9);
}

#[tokio::test]
async fn legacy_history_reads_cold_session_without_warming_actor() {
    tokio::task::LocalSet::new()
        .run_until(check_cold_history_read())
        .await;
}

async fn check_cold_history_read() {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("history.jsonl");
    let (mut journal, mut snapshot) = Journal::open(&path).unwrap();
    let mut settings = AgentSettings::demo();
    settings.roles[1].tools = vec!["history.read".into()];
    snapshot.next_id = 20;
    snapshot.agents.insert(
        1,
        Agent {
            id: 1,
            backend: None,
            name: "reader".into(),
            role: settings.roles[1].name.clone(),
            model: "demo".into(),
            workspace: root.path().into(),
            session: 2,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
        },
    );
    let mut message = Message::text("user", "冷档🙂正文");
    message.run = Some(11);
    let unrelated = Message::text("user", "unattributed archive text");
    for (id, messages) in [(2, vec![]), (7, vec![message, unrelated])] {
        snapshot.sessions.insert(
            id,
            Session {
                id,
                messages,
                summaries: vec![],
                context_revision: 0,
                context_tokens: 0,
                recovery: RecoveryState {
                    project: ProjectIdentity {
                        id: "cold-history-test".into(),
                    },
                    ..Default::default()
                },
            },
        );
    }
    snapshot.runs.insert(
        11,
        Run {
            id: 11,
            agent: 1,
            task: 12,
            subject: ExecutionSubject::Task(12),
            lease: 1,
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
    let mut foreign = snapshot.runs[&11].clone();
    foreign.id = 13;
    foreign.agent = 14;
    foreign.task = 15;
    foreign.subject = ExecutionSubject::Task(15);
    snapshot.runs.insert(foreign.id, foreign);
    crate::journal::register_appended_sources(&mut snapshot).unwrap();
    journal.append(&snapshot).unwrap();
    drop(journal);

    let (journal, snapshot) = Journal::open_referenced(&path).unwrap();
    assert!(!snapshot.sessions.contains_key(&7));
    let model = ScriptedModel(RefCell::new(
        [
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "read-cold".into(),
                    name: "history.read".into(),
                    arguments: json!({"run": 11, "offset": 1, "limit": 3}),
                }),
                ModelEvent::Finished,
            ]),
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "read-unattributed".into(),
                    name: "history.read".into(),
                    arguments: json!({"run": 11, "message_start": 1}),
                }),
                ModelEvent::Finished,
            ]),
            Ok(vec![
                ModelEvent::Call(ToolCall {
                    id: "read-foreign-run".into(),
                    name: "history.read".into(),
                    arguments: json!({"run": 13}),
                }),
                ModelEvent::Finished,
            ]),
        ]
        .into(),
    ));
    let StartedSession { client, runtime } = start(
        settings,
        BTreeMap::from([("demo".into(), Rc::new(model) as Rc<dyn Model>)]),
        Tools::default(),
        journal,
        snapshot,
    )
    .unwrap();
    let turn = client
        .command(Command::SendMessage {
            agent: 1,
            text: "Read the archived message".into(),
            blocks: vec![],
        })
        .await
        .unwrap();
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let state = runtime
                .capture_snapshot(crate::coordinator::Input::Snapshot)
                .await
                .unwrap();
            if state.turns[&turn].execution.state.terminal() {
                break state;
            }
            events.recv().await.unwrap();
        }
    })
    .await;
    client.shutdown().await.unwrap();
    let observed = observed.expect("history tool did not finish");
    assert!(!observed.sessions.contains_key(&7));
    let read = observed
        .tools
        .iter()
        .find(|tool| tool.id == "read-cold")
        .unwrap();
    assert_eq!(read.error, None);
    assert_eq!(read.output.as_ref().unwrap()["text"], "档🙂正");
    let denied = observed
        .tools
        .iter()
        .find(|tool| tool.id == "read-unattributed")
        .unwrap();
    assert!(matches!(denied.error, Some(Error::PermissionDenied(_))));
    assert!(denied.output.is_none());
    let foreign = observed
        .tools
        .iter()
        .find(|tool| tool.id == "read-foreign-run")
        .unwrap();
    assert!(matches!(
        &foreign.error,
        Some(Error::PermissionDenied(message)) if message == "history run"
    ));
    assert!(foreign.output.is_none());
    assert!(
        Journal::read_latest(&path)
            .unwrap()
            .sessions
            .contains_key(&7)
    );
}
