//! 真实回环HTTP、SQLite及Coordinator重启；重复tick不能重复付费。
use magumu::configuration::Config;
use magumu_run_controller::ActorClient as Client;
use magumu_run_controller::knowledge::{KnowledgeBackground, KnowledgeRuntime};
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

async fn start(
    root: &std::path::Path,
    url: &str,
) -> (Client, KnowledgeRuntime, Config) {
    let runtime = KnowledgeRuntime::open(
        &root.join("knowledge.sqlite3"),
        magumu_knowledge::ProjectIdentity {
            repository: "restart-fixture".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let (journal, mut snapshot) =
        Journal::open(&root.join("history.jsonl")).unwrap();
    if snapshot.agents.is_empty() {
        snapshot.next_id = 2;
        snapshot.agents.insert(
            1,
            Agent {
                backend: None,
                id: 1,
                name: "restart".into(),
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
                messages: (0..8)
                    .map(|index| Message::text("user", format!("原文{index}")))
                    .collect(),
                summaries: vec![],
                context_tokens: 0,
                context_revision: 0,
                recovery: Default::default(),
            },
        );
    }
    let mut config = Config::demo();
    config.knowledge = magumu_knowledge::MaintenanceConfig {
        enabled: true,
        model: "test".into(),
        schedule_ms: 25,
        max_request_tokens: 8192,
        window_tokens: 65536,
        ..Default::default()
    };
    let model = HttpModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: url.into(),
        model: "local".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let client = start_with_knowledge(
        application,
        config.agent.clone(),
        BTreeMap::from([("test".into(), Rc::new(model) as Rc<dyn Model>)]),
        Tools::default(),
        journal,
        snapshot,
        runtime.clone(),
    )
    .map(|started| started.runtime)
    .unwrap();
    (client, runtime, config)
}

async fn request(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut part = [0; 4096];
        let count = socket.read(&mut part).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&part[..count]);
        let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        else {
            continue;
        };
        let headers = String::from_utf8_lossy(&bytes[..end]);
        let length: usize = headers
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

async fn respond(socket: &mut tokio::net::TcpStream, frame: Value) {
    let body = format!("data: {frame}\n\ndata: [DONE]\n\n");
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
         Connection: close\r\nContent-Length: {}\r\n\r\n",
        body.len(),
    );
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn restart_replays_receipt_and_identical_prefix_costs_exactly_one_http_request()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            );
            let calls = Rc::new(Cell::new(0));
            let captured = calls.clone();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let server = tokio::task::spawn_local(async move {
                loop {
                    let (mut socket, _) = tokio::select! {
                        _ = stop.cancelled() => break,
                        socket = listener.accept() => socket.unwrap(),
                    };
                    let request = request(&mut socket).await;
                    let data: Value = serde_json::from_str(
                        request["messages"][1]["content"].as_str().unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        data["kind"], "Historian",
                        "空知识库不能发付费维护请求"
                    );
                    captured.set(captured.get() + 1);
                    let frame = json!({
                        "choices":[{
                            "delta":{"content":json!({
                                "summaries":["P1重启保留","P2重启保留"]
                            }).to_string()},
                            "finish_reason":"stop"
                        }],
                        "usage":{"prompt_tokens":90,"completion_tokens":10}
                    });
                    respond(&mut socket, frame).await;
                }
            });
            let mut before_delivery = None;
            for generation in 0..2 {
                // 每次使用全新Runtime、SQLite连接、Application与Coordinator。
                let (client, runtime, config) =
                    start(directory.path(), &url).await;
                if generation == 0 {
                    before_delivery =
                        Some(client.durable_snapshot().await.unwrap());
                }
                let background = KnowledgeBackground::start(
                    runtime.clone(),
                    client.clone(),
                    config.knowledge_settings(),
                    directory.path().into(),
                )
                .await
                .unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if !client.snapshot().await.unwrap().sessions[&2]
                            .recovery
                            .knowledge_publications
                            .is_empty()
                        {
                            break;
                        }
                        assert!(
                            runtime.maintenance_error().is_none(),
                            "{:?}",
                            runtime.maintenance_error()
                        );
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                // 多次真实tick，覆盖同进程与重启后的幂等性。
                tokio::time::sleep(Duration::from_millis(150)).await;
                let snapshot = client.durable_snapshot().await.unwrap();
                assert_eq!(
                    snapshot.sessions[&2].recovery.knowledge_publications.len(),
                    1
                );
                assert_eq!(
                    snapshot.sessions[&2].recovery.compartments.len(),
                    2
                );
                assert_eq!(calls.get(), 1, "generation={generation}");
                assert_eq!(
                    runtime.status().unwrap().spending.recorded_input_tokens,
                    90
                );
                background.shutdown().await.unwrap();
                client.shutdown().await.unwrap();
                client.application().shutdown().await.unwrap();
                drop((client, runtime));
                if generation == 0 {
                    // 模拟SQLite已发布、Journal尚未消费receipt的崩溃边界。
                    // 下次全新Coordinator须先重放handoff，再按新持久快照规划。
                    let (mut journal, _) =
                        Journal::open(&directory.path().join("history.jsonl"))
                            .unwrap();
                    journal.append(before_delivery.as_ref().unwrap()).unwrap();
                }
            }
            cancel.cancel();
            server.await.unwrap();
        })
        .await;
}
#[path = "../../run-controller/tests/support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
