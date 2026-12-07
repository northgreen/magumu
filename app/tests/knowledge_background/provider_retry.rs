//! Provider 内部重试必须逐次持久预留费用，拒绝后没有第二次 HTTP
use super::*;
use magumu_knowledge::{Clock, MaintenanceJobs, SystemClock};
use tokio::net::TcpListener;

#[tokio::test]
async fn provider_retries_reserve_cost_per_attempt_and_publication() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (allowed, cancelled) in
                [(false, false), (true, false), (true, true)]
            {
                scenario(allowed, cancelled).await;
            }
        })
        .await;
}

async fn scenario(allowed: bool, cancelled: bool) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (active, ready) = tokio::sync::oneshot::channel();
    let server = tokio::task::spawn_local(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        assert_eq!(read(&mut socket).await["model"], "verify");
        let body = r#"{"error":{"code":"busy"}}"#;
        let response = format!(
            "HTTP/1.1 409 Busy\r\nRetry-After: 0\r\n\
            Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        drop(socket);
        if allowed {
            let (mut socket, _) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                listener.accept(),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(read(&mut socket).await["model"], "verify");
            if cancelled {
                socket
                    .write_all(
                        concat!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n",
                            "Content-Length: 99\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                active.send(()).unwrap();
                let mut byte = [0];
                let drained = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    socket.read(&mut byte),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(drained, 0, "取消须关闭已经计费的HTTP尝试");
            } else {
                reply(&mut socket, json!({"actions": []}).to_string()).await;
            }
        }
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(80),
                listener.accept()
            )
            .await
            .is_err(),
            "超额或成功后又发起了请求"
        );
    });
    let mut config = config(true);
    config.default_model = Some("p/verify".into());
    config.knowledge.model = "p/verify".into();
    config.knowledge.jobs = MaintenanceJobs {
        verify: true,
        deduplicate: false,
        extract_primer: false,
        evaluate_notes: false,
        historian: false,
    };
    config.knowledge.window_tokens =
        config.knowledge.max_request_tokens * if allowed { 2 } else { 1 };
    config.providers = vec![
        serde_json::from_value(json!({
            "name": "p",
            "adapter": "openai-chat-completions",
            "endpoint": format!("http://{address}/chat"),
            "retry": {
                "rules": [{"id": "busy", "code": ["busy"], "max_attempts": 3}]
            },
            "models": [{
                "name": "verify",
                "model": "verify",
                "context_length": 131072,
                "max_output_tokens": 4096
            }]
        }))
        .unwrap(),
    ];
    let runtime = KnowledgeRuntime::open(
        &root.path().join("knowledge.sqlite3"),
        magumu_knowledge::ProjectIdentity {
            repository: "provider-retry".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    components::adapter::install_builtin_with_attachments(
        &app,
        AttachmentStore::new(root.path().join("attachments")),
    )
    .await
    .unwrap();
    let models = components::providers::install(&app, &config.providers)
        .await
        .unwrap();
    let mut snapshot = seed(root.path());
    snapshot.agents.get_mut(&1).unwrap().model = "p/verify".into();
    let client = start_with_knowledge(
        app.clone(),
        config.agent.clone(),
        models,
        Tools::in_application(app.clone()),
        Journal::memory(),
        snapshot,
        runtime.clone(),
    )
    .map(|started| started.runtime)
    .unwrap();
    client.durable_snapshot().await.unwrap();
    let background = KnowledgeBackground::start(
        runtime.clone(),
        client.clone(),
        config.knowledge_settings(),
        root.path().into(),
    )
    .await
    .unwrap();
    seed_paid_jobs(&runtime);
    if cancelled {
        ready.await.unwrap();
        background.shutdown().await.unwrap();
        assert!(
            runtime
                .store
                .publications("maintenance")
                .unwrap()
                .is_empty()
        );
        assert_spending(&runtime, &config);
        server.await.unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
        return;
    }
    until(&client, |_| {
        runtime.maintenance_error().is_some()
            || !runtime
                .store
                .publications("maintenance")
                .unwrap()
                .is_empty()
    })
    .await;
    if allowed {
        assert!(runtime.maintenance_error().is_none());
        let records = runtime.store.publications("maintenance").unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].reserved_tokens, 2 * 65536);
        assert_eq!(records[0].reserved_money_micros, 2 * 65536);
    } else {
        assert_eq!(
            runtime.maintenance_error(),
            Some(Error::Knowledge(magumu_knowledge::Error::Budget))
        );
    }
    assert_spending(&runtime, &config);
    server.await.unwrap();
    background.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

fn assert_spending(runtime: &KnowledgeRuntime, config: &Config) {
    let spending = runtime
        .store
        .spending_status(config.knowledge.window_ms, SystemClock.now_ms())
        .unwrap();
    assert_eq!(spending.reserved_tokens, config.knowledge.window_tokens);
    assert_eq!(
        spending.reserved_money_micros,
        config.knowledge.window_tokens
    );
}
