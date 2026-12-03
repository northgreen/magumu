//! 各付费工作实际HTTP路由与每次fallback的持久费用预留。
use super::*;
use magumu_knowledge::{TaskModel, Thinking};
use tokio::net::TcpListener;

fn route(model: &str, thinking: Thinking) -> TaskModel {
    TaskModel {
        model: Some(model.into()),
        fallback: None,
        thinking: Some(thinking),
    }
}

fn routed_config() -> Config {
    let mut config = config(true);
    let routes = &mut config.knowledge.task_models;
    routes.dreamer = route("dreamer", Thinking::Medium);
    routes.dreamer.fallback = Some(vec!["backup".into()]);
    routes.verify = route("verify", Thinking::High);
    routes.extract_primer = route("primer", Thinking::Off);
    routes.historian = route("historian", Thinking::Low);
    config
}

async fn fail(socket: &mut tokio::net::TcpStream, status: u16) {
    let body = "{\"error\":{\"message\":\"ROUTE_FIRST_ERROR\"}}";
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status} rejected\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
                body.len(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn task_overrides_dreamer_inheritance_and_fallback_reach_real_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", listener.local_addr().unwrap());
            let server = tokio::task::spawn_local(async move {
                for (model, thinking, kind, failed) in [
                    ("verify", "high", "Verify", true),
                    ("backup", "high", "Verify", false),
                    ("dreamer", "medium", "Deduplicate", false),
                    ("primer", "none", "ExtractPrimer", false),
                    ("historian", "low", "Historian", false),
                ] {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = read(&mut socket).await;
                    assert_eq!(body["model"], model);
                    assert_eq!(body["reasoning_effort"], thinking);
                    assert!(body.get("tools").is_none());
                    let payload: Value =
                        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap())
                            .unwrap();
                    assert_eq!(payload["kind"], kind);
                    if failed {
                        fail(&mut socket, 503).await;
                    } else {
                        let value = if kind == "Historian" {
                            json!({"summaries": ["授权来源的P1", "授权来源的P2"]})
                        } else {
                            json!({"actions": []})
                        };
                        reply(&mut socket, value.to_string()).await;
                    }
                }
            });
            let config = routed_config();
            let (client, runtime) = boot_with_config(root.path(), url, config.clone()).await;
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
            until(&client, |_| {
                runtime
                    .store
                    .publications("maintenance")
                    .unwrap()
                    .iter()
                    .filter(|p| p.lease.job != "notes")
                    .count()
                    == 4
            })
            .await;
            server.await.unwrap();
            assert!(runtime.maintenance_error().is_none());
            let publications = runtime.store.publications("maintenance").unwrap();
            let verify = publications
                .iter()
                .find(|p| p.lease.job == "verify")
                .unwrap();
            assert_eq!(verify.reserved_tokens, 2 * 65536);
            assert_eq!(verify.reserved_money_micros, 2 * 65536);
            assert_eq!(
                publications.iter().map(|p| p.reserved_tokens).sum::<u64>(),
                5 * 65536
            );
            background.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}

async fn blocked_fallback(status: u16, quota: bool) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let mut config = routed_config();
    config.knowledge.jobs = magumu_knowledge::MaintenanceJobs {
        verify: true,
        deduplicate: false,
        extract_primer: false,
        evaluate_notes: false,
        historian: false,
    };
    if quota {
        config.knowledge.window_tokens = config.knowledge.max_request_tokens;
    }
    let (client, runtime) =
        boot_with_config(root.path(), url, config.clone()).await;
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
    let (mut socket, _) = listener.accept().await.unwrap();
    assert_eq!(read(&mut socket).await["model"], "verify");
    fail(&mut socket, status).await;
    until(&client, |_| runtime.maintenance_error().is_some()).await;
    assert_eq!(
        runtime.maintenance_error(),
        Some(Error::Knowledge(if quota {
            magumu_knowledge::Error::Budget
        } else {
            magumu_knowledge::Error::Denied
        },))
    );
    assert!(
        runtime
            .store
            .publications("maintenance")
            .unwrap()
            .is_empty()
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(30),
            listener.accept()
        )
        .await
        .is_err()
    );
    background.shutdown().await.unwrap();
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn permission_denial_stops_paid_fallback() {
    tokio::task::LocalSet::new()
        .run_until(blocked_fallback(403, false))
        .await;
}

#[tokio::test]
async fn fallback_has_its_own_budget_admission_before_any_http() {
    tokio::task::LocalSet::new()
        .run_until(blocked_fallback(503, true))
        .await;
}
