//! 开启维护后的真实HTTP、共享宿主并发槽、usage及原子投影验收。
#[path = "knowledge_background/provider_retry.rs"]
mod provider_retry;
#[path = "knowledge_background/routing.rs"]
mod routing;
#[path = "knowledge_background/scheduling.rs"]
mod scheduling;
use magumu::configuration::Config;
use magumu_run_controller::ActorClient as Client;
use magumu_run_controller::knowledge::{KnowledgeBackground, KnowledgeRuntime};
use magumu_run_controller::*;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};
use tokio_util::sync::CancellationToken;

async fn read(socket: &mut tokio::net::TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut part = [0; 4096];
        let n = socket.read(&mut part).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&part[..n]);
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n")
        {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let length: usize = header
                .lines()
                .find_map(|line| {
                    line.to_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + length {
                return serde_json::from_slice(
                    &bytes[end + 4..end + 4 + length],
                )
                .unwrap();
            }
        }
    }
}
async fn reply(socket: &mut tokio::net::TcpStream, text: String) {
    let frame = json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":90,"completion_tokens":10}});
    let body = format!("data: {frame}\n\ndata: [DONE]\n\n");
    socket
        .write_all(
            format!(
                concat!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n",
                    "Connection: close\r\nContent-Length: {}\r\n\r\n{body}"
                ),
                body.len(),
                body = body,
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}
fn config(enabled: bool) -> Config {
    let mut config = Config::demo();
    config.context_limit = 100000;
    config.max_per_model = Some(1);
    config.knowledge = magumu_knowledge::MaintenanceConfig {
        task_models: Default::default(),
        enabled,
        jobs: magumu_knowledge::MaintenanceJobs::default(),
        model: "test".into(),
        schedule_ms: 60000,
        lease_ms: 60000,
        window_ms: 86400000,
        max_request_tokens: 65536,
        window_tokens: 524288,
        window_money_micros: Some(524288),
        price_per_million_micros: Some(1000000),
    };
    config
}
fn seed(root: &std::path::Path) -> Snapshot {
    let mut snapshot = Snapshot {
        next_id: 2,
        ..Snapshot::default()
    };
    snapshot.agents.insert(
        1,
        Agent {
            backend: None,
            id: 1,
            name: "foreground".into(),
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
            Message::text("user", "OLD_PREFIX ".repeat(2500)),
            Message::text("assistant", "tail ".repeat(2800)),
            Message::text("user", "recent-user-1"),
            Message::text("assistant", "recent-assistant-1"),
            Message::text("user", "recent-user-2"),
            Message::text("assistant", "recent-assistant-2"),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 0,
        recovery: RecoveryState {
            project: ProjectIdentity {
                id: "http-maintenance".into(),
            },
            ..Default::default()
        },
    };
    synchronize(&mut session).unwrap();
    snapshot.sessions.insert(2, session);
    snapshot
}
async fn boot(
    root: &std::path::Path,
    url: String,
    enabled: bool,
) -> (Client, KnowledgeRuntime) {
    boot_with_config(root, url, config(enabled)).await
}
async fn boot_with_config(
    root: &std::path::Path,
    url: String,
    config: Config,
) -> (Client, KnowledgeRuntime) {
    boot_with_snapshot(root, url, config, seed(root)).await
}

async fn boot_with_snapshot(
    root: &std::path::Path,
    url: String,
    config: Config,
    snapshot: Snapshot,
) -> (Client, KnowledgeRuntime) {
    let runtime = KnowledgeRuntime::open(
        &root.join("knowledge.sqlite3"),
        magumu_knowledge::ProjectIdentity {
            repository: "fixture".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let mut aliases = std::collections::BTreeSet::from(["test".to_string()]);
    for kind in [
        magumu_knowledge::JobKind::Verify,
        magumu_knowledge::JobKind::Deduplicate,
        magumu_knowledge::JobKind::ExtractPrimer,
        magumu_knowledge::JobKind::Historian,
    ] {
        aliases.extend(
            config
                .knowledge
                .task_models
                .route(&kind)
                .candidates("test")
                .unwrap(),
        );
    }
    let models = aliases
        .into_iter()
        .map(|alias| {
            let model = HttpModel::new(&HttpModelSettings {
                name: alias.clone(),
                endpoint: url.clone(),
                model: if alias == "test" {
                    "local".into()
                } else {
                    alias.clone()
                },
                api_key_env: None,
                api_key: None,
                timeouts: Default::default(),
            })
            .unwrap()
            // 本回环fixture实现Chat Completions所映射的全部推理等级。
            .with_thinking_levels(vec![
                magumu_knowledge::Thinking::Off,
                magumu_knowledge::Thinking::Minimal,
                magumu_knowledge::Thinking::Low,
                magumu_knowledge::Thinking::Medium,
                magumu_knowledge::Thinking::High,
            ]);
            (alias, Rc::new(model) as Rc<dyn Model>)
        })
        .collect();
    let (journal, _) = Journal::open(&root.join("history.jsonl")).unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    // 条件HEAD使用本宿主的中立审计域；模型夹具自有的宿主不能代替它。
    magumu_model::network_audit::ensure(&app).await.unwrap();
    let client = start_with_knowledge(
        app,
        config.agent,
        models,
        Tools::default(),
        journal,
        snapshot,
        runtime.clone(),
    )
    .map(|started| started.runtime)
    .unwrap();
    (client, runtime)
}
async fn until(
    client: &Client,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut events = client.subscribe();
        loop {
            let snapshot = client.snapshot().await.unwrap();
            if predicate(&snapshot) {
                return snapshot;
            }
            tokio::select! {
                _=events.recv()=>{},
                _=tokio::time::sleep(std::time::Duration::from_millis(20))=>{},
            }
        }
    })
    .await
    .unwrap()
}

fn seed_paid_jobs(runtime: &KnowledgeRuntime) {
    let source = runtime.store.original_metadata().unwrap()[0].source.clone();
    for index in 0..2 {
        runtime
            .store
            .write(
                "maintenance",
                magumu_knowledge::Draft {
                    kind: magumu_knowledge::EntryKind::Memory(
                        magumu_knowledge::Category::Architecture,
                    ),
                    content: format!("有输入的付费维护fixture {index}"),
                    sources: vec![source.clone()],
                },
            )
            .unwrap();
    }
}

#[tokio::test]
async fn maintenance_rejects_text_exceeding_the_requested_output_limit() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read(&mut socket).await;
                assert_eq!(request["max_tokens"], 32);
                // 完整且协议合法的响应；只因超过最终32*4字节上限而拒绝。
                reply(
                    &mut socket,
                    json!({"summaries":["a".repeat(256)]}).to_string(),
                )
                .await;
            });
            let mut config = config(true);
            config.output_reserve = 32;
            let (client, runtime) =
                boot_with_config(root.path(), url, config.clone()).await;
            let background = KnowledgeBackground::start(
                runtime.clone(),
                client.clone(),
                config.knowledge_settings(),
                root.path().into(),
            )
            .await
            .unwrap();
            until(&client, |snapshot| {
                runtime.maintenance_error().is_some()
                    || !snapshot.sessions[&2].recovery.compartments.is_empty()
            })
            .await;
            assert_eq!(
                runtime.maintenance_error(),
                Some(Error::Knowledge(magumu_knowledge::Error::Budget))
            );
            assert!(
                runtime
                    .store
                    .publications("maintenance")
                    .unwrap()
                    .iter()
                    .all(|publication| publication.lease.job != "historian")
            );
            assert!(
                client.durable_snapshot().await.unwrap().sessions[&2]
                    .recovery
                    .compartments
                    .is_empty()
            );
            server.await.unwrap();
            background.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn enabled_http_historian_consumes_projection_and_restarts_without_duplicate_receipt()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            );
            let requests = Rc::new(RefCell::new(Vec::new()));
            let captured = requests.clone();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let server = tokio::task::spawn_local(async move {
                loop {
                    let accepted = tokio::select! {
                        _=stop.cancelled()=>break,
                        result=listener.accept()=>result.unwrap(),
                    };
                    let mut socket = accepted.0;
                    let request = read(&mut socket).await;
                    let data = serde_json::from_str::<Value>(
                        request["messages"][1]["content"].as_str().unwrap(),
                    );
                    let text = if data.as_ref().is_ok_and(|data| data["kind"] == "Historian") {
                        json!({"summaries":["HTTP_P1_ACTUAL_CONTEXT","HTTP_P2_ACTUAL_CONTEXT"]})
                            .to_string()
                    } else if data.is_ok() {
                        json!({"actions":[]}).to_string()
                    } else {
                        "foreground-finished".into()
                    };
                    captured.borrow_mut().push(request);
                    reply(&mut socket, text).await;
                }
            });
            let mut initial = seed(root.path());
            let cold = 3;
            let mut archive = initial.sessions[&2].clone();
            archive.id = cold;
            archive.recovery.sources.clear();
            archive.messages[0].content = "UNBOUND_ARCHIVE ".repeat(2500);
            synchronize(&mut archive).unwrap();
            initial.sessions.insert(cold, archive);
            initial.next_id = cold + 1;
            let (client, runtime) =
                boot_with_snapshot(root.path(), url, config(true), initial).await;
            let background = KnowledgeBackground::start(
                runtime.clone(),
                client.clone(),
                config(true).knowledge_settings(),
                root.path().into(),
            )
            .await
            .unwrap();
            // 观测：持久publication被Coordinator真实消费，且回收与两层摘要同一检查点。
            let seen = Cell::new(usize::MAX);
            let snapshot = until(&client, |snapshot| {
                if seen.replace(requests.borrow().len()) != requests.borrow().len() {
                    eprintln!(
                        "HTTP={} snapshot={} layers={} notices={:?}",
                        requests.borrow().len(),
                        snapshot.sequence,
                        snapshot.sessions[&2].recovery.compartments.len(),
                        snapshot.notices
                    );
                }
                snapshot.sessions[&2].recovery.compartments.len() == 2
                    || runtime.maintenance_error().is_some()
            })
            .await;
            assert!(
                runtime.maintenance_error().is_none(),
                "{:?}; HTTP count={}",
                runtime.maintenance_error(),
                requests.borrow().len()
            );
            eprintln!("已观察Historian发布，HTTP={}", requests.borrow().len());
            let recovery = &snapshot.sessions[&2].recovery;
            assert_eq!(recovery.knowledge_publications.len(), 1);
            assert!(
                recovery
                    .operations
                    .iter()
                    .any(|operation| matches!(operation.status, ProjectionStatus::Applied { .. }))
            );
            let publications = runtime.store.publications("maintenance").unwrap();
            assert!(
                publications
                    .iter()
                    .filter(|publication| publication.lease.job != "notes")
                    .all(|publication| publication.usage.input_tokens == 90
                        && publication.usage.output_tokens == 10
                        && publication.reserved_money_micros > 0),
                "{publications:?}"
            );
            assert!(
                requests
                    .borrow()
                    .iter()
                    .all(|request| request["tools"].as_array().is_none_or(Vec::is_empty))
            );
            let turn = client
                .command(Command::SendMessage {
                    agent: 1,
                    text: "观察实际上下文".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let finished = until(&client, |snapshot| {
                matches!(
                    snapshot.turns[&turn].execution.state,
                    TaskState::Completed | TaskState::Failed | TaskState::AwaitingInput
                )
            })
            .await;
            assert_eq!(
                finished.turns[&turn].execution.state,
                TaskState::Completed,
                "{:?}",
                finished.turns[&turn].execution.error
            );
            let actual = requests.borrow().last().unwrap().clone();
            assert!(
                actual["messages"]
                    .to_string()
                    .contains("HTTP_P2_ACTUAL_CONTEXT")
            );
            assert!(
                !actual["messages"]
                    .to_string()
                    .contains("OLD_PREFIX OLD_PREFIX")
            );
            background.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
            drop(client);
            let (journal, recovered) = Journal::open(&root.path().join("history.jsonl")).unwrap();
            assert_eq!(
                recovered.sessions[&2].recovery.knowledge_publications.len(),
                1
            );
            assert_eq!(recovered.sessions[&2].recovery.compartments.len(), 2);
            assert!(recovered.sessions[&cold].messages[0]
                .content.contains("UNBOUND_ARCHIVE"));
            assert!(requests.borrow().iter().all(|request| {
                !request["messages"].to_string().contains("UNBOUND_ARCHIVE")
            }));
            assert!(
                recovered.sessions[&2].messages[0]
                    .content
                    .contains("OLD_PREFIX")
            );
            drop(journal);
            cancel.cancel();
            server.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn background_and_foreground_share_one_real_http_slot_and_shutdown_cancels_socket()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            );
            let started = Rc::new(Notify::new());
            let accepted = started.clone();
            let release = Rc::new(Notify::new());
            let gate = release.clone();
            let count = Rc::new(Cell::new(0));
            let observed = count.clone();
            let stop = CancellationToken::new();
            let cancel = stop.clone();
            let server = tokio::task::spawn_local(async move {
                let (mut first, _) = listener.accept().await.unwrap();
                let _request = read(&mut first).await;
                observed.set(1);
                accepted.notify_one();
                // 第一个维护HTTP停住时继续accept，若宿主槽失效会观察到第二连接。
                tokio::select! {
                    _=gate.notified()=>{},
                    _=listener.accept()=>panic!("前台绕过共享宿主模型槽"),
                }
                reply(&mut first, json!({"actions":[]}).to_string()).await;
                {
                    let (mut socket, _) = tokio::select! {
                        _ = cancel.cancelled() => return,
                        result = listener.accept() => result.unwrap(),
                    };
                    let _ = read(&mut socket).await;
                    observed.set(observed.get() + 1);
                    // 后续请求故意不响应；shutdown必须关闭真实socket。
                    let mut byte = [0];
                    let n = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        socket.read(&mut byte),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    assert_eq!(n, 0, "取消必须关闭连接");
                }
            });
            let (client, runtime) = boot(root.path(), url, true).await;
            let background = KnowledgeBackground::start(
                runtime.clone(),
                client.clone(),
                config(true).knowledge_settings(),
                root.path().into(),
            )
            .await
            .unwrap();
            seed_paid_jobs(&runtime);
            started.notified().await;
            let turn = client
                .command(Command::SendMessage {
                    agent: 1,
                    text: "并发前台".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            assert_eq!(count.get(), 1);
            // 先取消前台排队，再释放维护，确保被取消的前台不会发送HTTP。
            client
                .command(Command::CancelCurrent { agent: 1 })
                .await
                .unwrap();
            until(&client, |snapshot| {
                snapshot.turns[&turn].execution.state == TaskState::Cancelled
            })
            .await;
            release.notify_one();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while count.get() < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(10))
                        .await;
                }
            })
            .await
            .unwrap();
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                background.shutdown(),
            )
            .await
            .unwrap()
            .unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
            stop.cancel();
            server.await.unwrap();
            assert_eq!(count.get(), 2);
        })
        .await;
}
#[path = "../../run-controller/tests/support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
