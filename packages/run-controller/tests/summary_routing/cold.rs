//! SQLite 冷历史超过执行字节上限时，验证摘要持久化与回环生成的顺序。
use super::{request, response_with_usage, routing_config, seed, turn};
use composition_host::ExecutionSettings;
use magumu_run_controller::{
    Application, AttachmentStore, Client, Error, Journal, Message, Session,
    TaskState, Tools, components, start_in_application,
};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::{net::TcpListener, sync::oneshot, task::LocalSet};

const COMPUTE_BYTES: usize = 256 * 1024;
const OLD_MESSAGES: usize = 44;
const OLD_MARKER: &str = "COLD_ARCHIVE_SOURCE";
const RESULT: &str = "ROUTED_RESULT";

#[tokio::test]
async fn cold_summary_is_durable_before_one_foreground_request() {
    LocalSet::new().run_until(cold_turn(200)).await;
}

#[tokio::test]
async fn cold_summary_denial_fails_turn_without_foreground() {
    LocalSet::new().run_until(cold_turn(403)).await;
}

async fn cold_turn(summary_status: u16) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("journal.jsonl");
    let original = seed_archive(&path);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let (client, app) = boot(&path, &url).await;
    let (stop, stopped) = oneshot::channel();
    let completed = async {
        let id = turn(&client).await;
        let execution = loop {
            let journal = path.clone();
            let stored = tokio::task::spawn_blocking(move || {
                Journal::read_latest(&journal).unwrap()
            })
            .await
            .unwrap();
            if let Some(turn) = stored.turns.get(&id)
                && turn.execution.state.terminal()
            {
                break turn.execution.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        stop.send(()).unwrap();
        execution
    };
    let (execution, requests) = tokio::time::timeout(
        Duration::from_secs(60),
        async {
            tokio::join!(
                completed,
                serve(listener, &path, summary_status, stopped)
            )
        },
    )
    .await
    .unwrap_or_else(|error| {
        let stored = Journal::read_latest(&path).unwrap();
        let stages: Vec<_> = stored
            .runs
            .values()
            .map(|run| (run.id, &run.state, &run.error, run.requests.len()))
            .collect();
        panic!(
            "cold turn did not drain: {error}; runs={stages:?}; summaries={}",
            stored.sessions[&2].summaries.len()
        );
    });
    let stored = Journal::read_latest(&path).unwrap();
    let session = &stored.sessions[&2];
    assert_eq!(&session.messages[..original.len()], original.as_slice());
    if summary_status == 200 {
        assert_eq!(
            execution.state,
            TaskState::Completed,
            "{:?}",
            execution.error
        );
        assert!(
            requests.0 > 1,
            "cold archive must require multiple summary requests"
        );
        assert_eq!(requests.1, 1);
        assert_summary(session);
        let reply = session.messages.last().unwrap();
        assert_eq!((&*reply.role, &*reply.content), ("assistant", RESULT));
    } else {
        assert_eq!(execution.state, TaskState::Failed);
        assert!(
            matches!(
                execution.error,
                Some(Error::ModelHttp { status: 403, .. })
            ),
            "unexpected cold compression error: {:?}",
            execution.error
        );
        assert_eq!(requests, (1, 0));
        assert!(session.summaries.is_empty());
    }
}

fn seed_archive(path: &Path) -> Vec<Message> {
    let mut history: Vec<_> = (0..OLD_MESSAGES)
        .map(|ordinal| {
            let body =
                " amber cedar iron river quartz winter field".repeat(150);
            Message::text("assistant", format!("{OLD_MARKER} {ordinal}{body}"))
        })
        .collect();
    assert!(
        history.iter().map(|m| m.content.len()).sum::<usize>() > COMPUTE_BYTES
    );
    for message in &history {
        let group = serde_json::to_vec(&[message]).unwrap();
        assert!(group.len() < 8 * 1024);
    }
    for tail in ["retained one", "retained two", "retained three"] {
        history.push(Message::text("assistant", tail));
    }
    let mut snapshot = seed(path.parent().unwrap(), history.clone());
    magumu_context::register_appended_sources(snapshot.sessions.values_mut())
        .unwrap();
    let (mut journal, _) = Journal::open(path).unwrap();
    journal.append(&snapshot).unwrap();
    assert!(path.with_extension("sqlite").is_file());
    history
}

async fn boot(path: &Path, url: &str) -> (Client, Application) {
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(ExecutionSettings {
        workers: 1,
        cpu_concurrency: 1,
        max_payload_bytes: COMPUTE_BYTES,
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(app.compute().max_payload_bytes(), COMPUTE_BYTES);
    let attachments = AttachmentStore::new(path.with_extension("attachments"));
    components::adapter::install_builtin_with_attachments(&app, attachments)
        .await
        .unwrap();
    let mut config = routing_config(url, true);
    config.providers[0].models[0].context_length = 4096;
    config.providers[0].models[1].context_length = 8192;
    let models = components::providers::install(&app, &config.providers)
        .await
        .unwrap();
    let (journal, snapshot) = Journal::open_referenced(path).unwrap();
    let session = &snapshot.sessions[&2];
    assert!(session.summaries.is_empty());
    assert!(session.recovery.materialized.is_none());
    assert_eq!(session.recovery.sources.len(), session.messages.len());
    let client = start_in_application(
        app.clone(),
        config,
        models,
        Tools::in_application(app.clone()),
        journal,
        snapshot,
    )
    .unwrap()
    .client;
    client.wait_ready().await.unwrap();
    (client, app)
}

async fn serve(
    listener: TcpListener,
    path: &Path,
    summary_status: u16,
    mut stopped: oneshot::Receiver<()>,
) -> (usize, usize) {
    let (mut summaries, mut foreground) = (0, 0);
    loop {
        let (mut socket, _) = tokio::select! {
            biased;
            accepted = listener.accept() => accepted.unwrap(),
            done = &mut stopped => {
                done.unwrap();
                return (summaries, foreground);
            }
        };
        let body = request(&mut socket).await;
        let status = match body["model"].as_str() {
            Some("summary") => {
                assert_eq!(foreground, 0, "summary request after foreground");
                assert!(
                    serde_json::to_vec(&body).unwrap().len()
                        < COMPUTE_BYTES / 2
                );
                if summaries == 0 {
                    let stored = Journal::read_latest(path).unwrap();
                    let session = &stored.sessions[&2];
                    assert!(session.summaries.is_empty());
                    assert_eq!(session.messages.len(), OLD_MESSAGES + 4);
                    let fresh = session.messages.last().unwrap();
                    assert_eq!(
                        (&*fresh.role, &*fresh.content),
                        ("user", "continue")
                    );
                }
                summaries += 1;
                summary_status
            }
            Some("foreground") => {
                assert_eq!(
                    summary_status, 200,
                    "foreground after summary denial"
                );
                assert_eq!(foreground, 0, "duplicate foreground request");
                assert!(summaries > 1);
                assert_foreground(path, &body);
                foreground += 1;
                200
            }
            model => panic!("unexpected request model: {model:?}"),
        };
        response_with_usage(&mut socket, status, None).await;
    }
}

fn assert_foreground(path: &Path, request: &Value) {
    let stored = Journal::read_latest(path).unwrap();
    let summary = assert_summary(&stored.sessions[&2]);
    let messages = request["messages"].as_array().unwrap();
    let contents = messages.iter().map(|m| m["content"].as_str().unwrap());
    assert!(contents.clone().any(|body| body.contains(summary)));
    assert!(contents.clone().all(|body| !body.contains(OLD_MARKER)));
    for tail in ["retained one", "retained two", "retained three", "continue"] {
        assert!(
            contents.clone().any(|body| body == tail),
            "foreground missing {tail:?}"
        );
    }
}

fn assert_summary(session: &Session) -> &str {
    let [summary] = session.summaries.as_slice() else {
        panic!("expected one durable summary, got {:?}", session.summaries);
    };
    assert_eq!(summary.start..summary.end, 0..OLD_MESSAGES);
    assert!(summary.active);
    assert!(summary.text.contains(RESULT));
    &summary.text
}
