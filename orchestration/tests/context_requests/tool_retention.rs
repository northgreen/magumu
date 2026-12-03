//! 真实回环HTTP观察Prepare和Historian使用同一每工具策略。
use super::*;

fn batch(names: &[(&str, &str)]) -> Vec<Message> {
    let mut owner = Message::text("assistant", "CALL_OWNER");
    let mut results = Vec::new();
    for (slot, (name, text)) in names.iter().enumerate() {
        // 每批都复用provider ID；身份只能来自稳定owner/slot。
        let id = format!("reused-{slot}");
        owner.calls.push(ToolCall {
            id: id.clone(),
            name: (*name).into(),
            arguments: json!({}),
        });
        let mut result = Message::text("tool", *text);
        result.call_id = Some(id);
        results.push(result);
    }
    [vec![owner], results].concat()
}

fn retention_seed(root: &std::path::Path, historian: bool) -> Snapshot {
    let mut snapshot = seed(root, Snapshot::default());
    let session = snapshot.sessions.get_mut(&2).unwrap();
    session.messages = [
        batch(&[("test.A", "A_OLD_RESULT")]),
        batch(&[("test.B", "B_OLD_RESULT")]),
        batch(&[("test.A", "A_RECENT_SLOT0"), ("test.A", "A_RECENT_SLOT1")]),
        batch(&[("test.B", "B_RECENT_RESULT")]),
        (0..4)
            .map(|_| Message::text("user", "tail ".repeat(900)))
            .collect(),
    ]
    .concat();
    synchronize(session).unwrap();
    if !historian {
        let sources = session.recovery.sources[..9]
            .iter()
            .map(|entry| entry.reference.clone())
            .collect::<Vec<_>>();
        for source in sources {
            session
                .recovery
                .reduce(&session.messages, source, 0)
                .unwrap();
        }
    }
    snapshot
}

async fn wait_historian(client: &Client) -> Snapshot {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if snapshot.sessions[&2].recovery.compartments.len() == 2 {
                return snapshot;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap()
}

async fn observe_retention(historian: bool, keep_a: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::task::spawn_local(async move {
        let mut requests = Vec::new();
        let count = if historian { 3 } else { 1 };
        for _ in 0..count {
            let (mut socket, _) = listener.accept().await.unwrap();
            requests.push(read_http(&mut socket).await);
            let frame = json!({"choices": [{
                "delta": {"content": "已核实的摘要或最终回复"},
                "finish_reason": "stop"
            }]});
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    let root = tempfile::tempdir().unwrap();
    let snapshot = retention_seed(root.path(), historian);
    let originals = snapshot.sessions[&2].messages.clone();
    let mut settings = config();
    settings.tool_retention = BTreeMap::from([
        ("test.A".into(), usize::from(keep_a)),
        ("test.B".into(), usize::from(!keep_a)),
        ("test.a".into(), 1024),
        ("test.B.extra".into(), 1024),
    ]);
    let http = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: format!("http://{address}/v1/chat/completions"),
        model: "local-retention-fixture".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let client = start(
        settings,
        BTreeMap::from([("test".into(), Rc::new(http) as Rc<dyn Model>)]),
        Tools::default(),
        Journal::memory(),
        snapshot,
    )
    .unwrap();
    if historian {
        client
            .command(Command::Compress { agent: 1 })
            .await
            .unwrap();
        let published = wait_historian(&client).await;
        // 在下一次Prepare前检查发布状态，防止Prepare掩盖Historian漏接线。
        assert_retention(
            &published.sessions[&2],
            keep_a,
            "historian_publication",
        );
    }
    let snapshot = run_turn(&client).await;
    let requests =
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .unwrap()
            .unwrap();
    client.shutdown().await.unwrap();
    let messages = requests.last().unwrap()["messages"].as_array().unwrap();
    let body = serde_json::to_string(messages).unwrap();
    assert!(!body.contains("A_OLD_RESULT"));
    assert!(!body.contains("B_OLD_RESULT"));
    assert_eq!(body.contains("A_RECENT_SLOT0"), keep_a);
    assert_eq!(body.contains("A_RECENT_SLOT1"), keep_a);
    assert_eq!(body.contains("B_RECENT_RESULT"), !keep_a);
    // 正文回收不删除协议弧，也不能把同provider ID的另一批错绑过来。
    let calls: usize = messages
        .iter()
        .filter_map(|m| m["tool_calls"].as_array())
        .map(Vec::len)
        .sum();
    assert_eq!(calls, 5);
    assert_eq!(messages.iter().filter(|m| m["role"] == "tool").count(), 5);
    assert_eq!(
        digest(&snapshot.sessions[&2].messages[..13]),
        digest(&originals)
    );
    assert!(snapshot.tools.is_empty(), "历史工具不能重放");
    assert_retention(
        &snapshot.sessions[&2],
        keep_a,
        "materialization_boundary_after_journal_confirmation",
    );
    println!(
        "HTTP retention: historian={historian}, keep_a={keep_a}, \
        requests={}, calls={calls}, results=5, raw_digest_unchanged=true",
        requests.len()
    );
}

fn assert_retention(session: &Session, keep_a: bool, reason: &str) {
    assert_eq!(session.recovery.stats.rebuild_reason, reason);
    for operation in &session.recovery.operations {
        let ordinal = session
            .recovery
            .locate(&operation.source, &session.messages)
            .unwrap();
        if ordinal >= 9 {
            continue;
        }
        let retained = if keep_a {
            (4..7).contains(&ordinal)
        } else {
            (7..9).contains(&ordinal)
        };
        assert_eq!(
            operation.status == ProjectionStatus::Pending,
            retained,
            "ordinal={ordinal}, status={:?}, reason={reason}",
            operation.status
        );
        if !retained {
            assert!(matches!(
                operation.status,
                ProjectionStatus::Applied { .. }
            ));
        }
    }
}

#[tokio::test]
async fn prepare_http_retains_a_exact_owner_slots_with_reused_provider_ids() {
    tokio::task::LocalSet::new()
        .run_until(observe_retention(false, true))
        .await;
}

#[tokio::test]
async fn prepare_http_swapping_policy_retains_b_instead_of_a() {
    tokio::task::LocalSet::new()
        .run_until(observe_retention(false, false))
        .await;
}

#[tokio::test]
async fn historian_publication_uses_retention_before_next_prepare_http() {
    tokio::task::LocalSet::new()
        .run_until(observe_retention(true, true))
        .await;
}

#[tokio::test]
async fn ctx_reduce_http_defers_until_idle_then_keeps_policy_results_and_journal_originals()
 {
    tokio::task::LocalSet::new().run_until(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::task::spawn_local(async move {
            let mut requests = Vec::new();
            for step in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                requests.push(read_http(&mut socket).await);
                let delta = if step == 0 {
                    json!({"tool_calls": (0..9).map(|ordinal| json!({
                        "index": ordinal,
                        "id": format!("reduce-{ordinal}"),
                        "type": "function",
                        "function": {
                            "name": "ctx_reduce",
                            "arguments": json!({
                                "session": 2,
                                "message": 901 + ordinal,
                                "part": "content"
                            }).to_string()
                        }
                    })).collect::<Vec<_>>()})
                } else {
                    json!({"content": "已消费保留证据"})
                };
                let frame = json!({"choices": [{
                    "delta": delta,
                    "finish_reason": if step == 0 { "tool_calls" } else { "stop" }
                }]});
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n"
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("retention.jsonl");
        let (journal, snapshot) = Journal::open(&path).unwrap();
        let mut seeded = retention_seed(root.path(), true);
        seeded.sequence = snapshot.sequence;
        let raw = digest(&seeded.sessions[&2].messages);
        let mut settings = config();
        settings.tool_retention.insert("test.A".into(), 1);
        let http = HttpModel::new(&HttpModelSettings {
            name: "test".into(),
            endpoint: format!("http://{address}/v1/chat/completions"),
            model: "local-magumu-request-fixture".into(),
            api_key_env: None,
            api_key: None,
            timeouts: Default::default(),
        }).unwrap();
        let models = BTreeMap::from([("test".into(), Rc::new(http) as Rc<dyn Model>)]);
        let client = start(
            settings.clone(),
            models.clone(),
            Tools::default(), journal, seeded,
        ).unwrap();
        let deferred = run_turn(&client).await;
        assert!(deferred.sessions[&2].recovery.operations.iter().all(|operation| {
            matches!(operation.status, ProjectionStatus::Pending)
        }));
        client.shutdown().await.unwrap();
        let (journal, mut reopened) = Journal::open(&path).unwrap();
        reopened.sessions.get_mut(&2).unwrap().recovery.materialized
            .as_mut().unwrap().last_used_ms = 0;
        let client = start(settings, models, Tools::default(), journal, reopened).unwrap();
        let snapshot = run_turn(&client).await;
        let requests = tokio::time::timeout(
            std::time::Duration::from_secs(10), server,
        ).await.unwrap().unwrap();
        client.shutdown().await.unwrap();
        let first = requests[0]["messages"].to_string();
        let stable = requests[1]["messages"].to_string();
        let next = requests[2]["messages"].to_string();
        for marker in ["A_OLD_RESULT", "B_OLD_RESULT", "B_RECENT_RESULT"] {
            assert!(first.contains(marker));
            assert!(stable.contains(marker), "未到物化边界必须保持已发送前缀");
            assert!(!next.contains(marker));
        }
        assert!(next.contains("A_RECENT_SLOT0"));
        assert!(next.contains("A_RECENT_SLOT1"));
        assert_eq!(snapshot.tools.len(), 9);
        assert!(snapshot.tools.iter().all(|tool| tool.name == "ctx_reduce"));
        let (_, reopened) = Journal::open(&path).unwrap();
        assert_eq!(digest(&reopened.sessions[&2].messages[..13]), raw);
        assert_retention(&reopened.sessions[&2], true,
            "materialization_boundary_after_journal_confirmation");
        println!("HTTP idle materialization: requests=3, ctx_reduce=9, \
            A slots retained, B reclaimed, reopened Journal original digest unchanged");
    }).await;
}
