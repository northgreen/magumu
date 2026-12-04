//! 各付费工作实际HTTP路由与每次fallback的持久费用预留。
use super::*;
use futures_util::FutureExt;
use magumu_knowledge::{TaskModel, Thinking};
use tokio::net::TcpListener;

/// 测试失败或等待取消后仍回收本用例拥有的server。
/// 成功路径先有界排空；panic保留原payload，回收也有独立上限。
async fn with_server(
    mut server: tokio::task::JoinHandle<()>,
    work: impl std::future::Future<Output = ()>,
) {
    let limit = std::time::Duration::from_secs(15);
    let outcome = tokio::time::timeout(
        limit,
        std::panic::AssertUnwindSafe(work).catch_unwind(),
    )
    .await;
    // 超时会丢弃work future，随后显式取消并等待server任务退出。
    let completed = if matches!(&outcome, Ok(Ok(()))) {
        tokio::time::timeout(limit, &mut server).await.ok()
    } else {
        None
    };
    let drained = completed.is_some();
    let cleanup = match completed {
        Some(result) => Ok(result),
        None => {
            server.abort();
            tokio::time::timeout(limit, &mut server).await
        }
    };
    match outcome {
        Ok(Err(payload)) => {
            assert!(cleanup.is_ok(), "失败后server回收超时");
            std::panic::resume_unwind(payload);
        }
        Err(error) => {
            assert!(cleanup.is_ok(), "取消后server回收超时");
            panic!("维护等待超时: {error}");
        }
        Ok(Ok(())) => {
            assert!(drained, "server排空超时，已取消回收");
            cleanup.expect("server回收超时").unwrap();
        }
    }
}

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
            let work = async {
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
                runtime.maintenance_error().is_some()
                    || runtime
                    .store
                    .publications("maintenance")
                    .unwrap()
                    .iter()
                    .filter(|p| p.lease.job != "notes")
                    .count()
                    == 4
            })
            .await;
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
            };
            with_server(server, work).await;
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
    // 首个HTTP也竞争后台typed失败，保持fixture原15秒时限。
    // 此路径的listener/socket为局部拥有，失败展开时直接释放。
    let cancelled = client.application().cancellation();
    let accepted =
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            tokio::select! {
                result = listener.accept() => result.unwrap(),
                _ = until(&client, |_| {
                    runtime.maintenance_error().is_some()
                }) => panic!(
                    "HTTP前维护失败: {:?}",
                    runtime.maintenance_error(),
                ),
                _ = cancelled.cancelled() => {
                    panic!("首个维护HTTP前应用已取消");
                }
            }
        })
        .await
        .expect("首个维护HTTP未到达");
    let (mut socket, _) = accepted;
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
