use super::*;

#[tokio::test]
async fn production_checker_rechecks_pending_without_waiting_for_hanging_model()
{
    use magumu_knowledge::{
        Clock, Draft, EntryKind, EntryState, MaintenanceAction, SystemClock,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let models =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", models.local_addr().unwrap());
            let mut config = config(true);
            config.knowledge.schedule_ms = 10;
            config.retrieval.conditions.push(
                serde_json::from_value(json!({
                    "checker": "file_exists",
                    "interface": "builtin",
                "tools": ["fs.metadata"],
                "http_origins": [],
                    "interval_ms": 10,
                    "timeout_ms": 1000,
                }))
                .unwrap(),
            );
            let (client, runtime) =
                boot_with_config(root.path(), url, config.clone()).await;
            let snapshot = client.durable_snapshot().await.unwrap();
            let source = runtime
                .source(&snapshot.sessions[&2].recovery.sources[0].reference)
                .unwrap();
            let background = KnowledgeBackground::start(
                runtime.clone(),
                client.clone(),
                config.knowledge_settings(),
                root.path().into(),
            )
            .await
            .unwrap();
            let note = runtime
                .store
                .write(
                    "maintenance",
                    Draft {
                        kind: EntryKind::Note {
                            session: None,
                            condition: Some(
                                json!({
                                    "checker": "file_exists",
                                    "arguments": {"path": "ready"},
                                })
                                .to_string(),
                            ),
                        },
                        content: "模型挂起期间观察文件".into(),
                        sources: vec![source],
                    },
                )
                .unwrap();

            // 保持真实HTTP连接挂起，不提供任何模型响应。
            seed_paid_jobs(&runtime);
            let (mut socket, _) = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                models.accept(),
            )
            .await
            .unwrap()
            .unwrap();
            let request = read(&mut socket).await;
            let job: Value = serde_json::from_str(
                request["messages"][1]["content"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(job["kind"], "Verify");
            until(&client, |_| {
                runtime
                    .store
                    .publications("maintenance")
                    .unwrap()
                    .iter()
                    .flat_map(|p| &p.actions)
                    .any(|a| {
                        matches!(a, MaintenanceAction::ScheduleCondition { .. })
                    })
            })
            .await;
            assert_eq!(
                runtime.store.get("maintenance", note.id).unwrap().state,
                EntryState::Pending
            );
            std::fs::write(root.path().join("ready"), "external-ready")
                .unwrap();
            until(&client, |_| {
                runtime.store.get("maintenance", note.id).unwrap().state
                    == EntryState::Ready
            })
            .await;
            let ready_count =
                runtime.store.publications("maintenance").unwrap().len();
            until(&client, |_| {
                runtime.store.publications("maintenance").unwrap().len()
                    >= ready_count + 2
            })
            .await;
            let publications =
                runtime.store.publications("maintenance").unwrap();
            assert_eq!(
                publications
                    .iter()
                    .flat_map(|p| &p.actions)
                    .filter(|a| matches!(a, MaintenanceAction::Surface { .. }))
                    .count(),
                1
            );
            assert!(publications.iter().all(|p| p.lease.job == "notes"));
            assert!(runtime.maintenance_error().is_none());
            // 多个tick不生成额外模型调用，免费job也不消耗预留费用。
            assert!(publications.iter().all(|p| p.reserved_tokens == 0));
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(30),
                    models.accept(),
                )
                .await
                .is_err()
            );
            background.shutdown().await.unwrap();
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    socket.read(&mut byte),
                )
                .await
                .unwrap()
                .unwrap(),
                0
            );
            runtime
                .store
                .acquire_lease(
                    "verify",
                    "after-shutdown",
                    SystemClock.now_ms(),
                    100,
                )
                .unwrap();
            runtime
                .store
                .acquire_lease(
                    "notes",
                    "after-shutdown",
                    SystemClock.now_ms(),
                    100,
                )
                .unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn application_config_rejects_unknown_duplicate_and_non_bool_job_switches() {
    Config::parse(&serde_json::to_string(&config(true)).unwrap()).unwrap();
    let mut value = serde_json::to_value(config(true)).unwrap();
    value["knowledge"]["jobs"]["unknown_job"] = true.into();
    assert!(Config::parse(&value.to_string()).is_err());
    value["knowledge"]["jobs"]
        .as_object_mut()
        .unwrap()
        .remove("unknown_job");
    value["knowledge"]["jobs"]["verify"] = 0.into();
    assert!(Config::parse(&value.to_string()).is_err());
    let duplicate = serde_json::to_string(&config(true))
        .unwrap()
        .replace("\"verify\":true", "\"verify\":true,\"verify\":false");
    assert!(Config::parse(&duplicate).is_err());
}

#[tokio::test]
async fn production_notes_only_accepts_empty_model_and_sends_no_model_http() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("ready"), "fixture").unwrap();
            let models =
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/chat", models.local_addr().unwrap());
            let mut config = config(true);
            config.knowledge.model.clear();
            config.knowledge.jobs = magumu_knowledge::MaintenanceJobs {
                verify: false,
                deduplicate: false,
                extract_primer: false,
                evaluate_notes: true,
                historian: false,
            };
            let (client, runtime) =
                boot_with_config(root.path(), url, config.clone()).await;
            let snapshot = client.durable_snapshot().await.unwrap();
            let source = runtime
                .source(&snapshot.sessions[&2].recovery.sources[0].reference)
                .unwrap();
            let background = KnowledgeBackground::start(
                runtime.clone(),
                client.clone(),
                config.knowledge_settings(),
                root.path().into(),
            )
            .await
            .unwrap();
            let note = runtime
                .store
                .write(
                    "maintenance",
                    magumu_knowledge::Draft {
                        kind: magumu_knowledge::EntryKind::Note {
                            session: None,
                            condition: Some(
                                json!({
                                    "checker": "file_exists",
                                    "arguments": {"path": "ready"},
                                })
                                .to_string(),
                            ),
                        },
                        content: "免费文件条件".into(),
                        sources: vec![source],
                    },
                )
                .unwrap();

            until(&client, |_| {
                runtime.store.get("maintenance", note.id).unwrap().state
                    == magumu_knowledge::EntryState::Ready
            })
            .await;
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    models.accept(),
                )
                .await
                .is_err()
            );
            assert!(runtime.maintenance_error().is_none());
            let publications =
                runtime.store.publications("maintenance").unwrap();
            assert_eq!(publications.len(), 1);
            assert_eq!(publications[0].reserved_tokens, 0);
            assert_eq!(publications[0].reserved_money_micros, 0);

            background.shutdown().await.unwrap();
            client.shutdown().await.unwrap();
            client.application().shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn production_job_switches_skip_http_and_paid_failures_still_surface_notes()
 {
    use magumu_knowledge::{Draft, EntryKind, EntryState, JobKind};
    for disabled in [
        None,
        Some(JobKind::Verify),
        Some(JobKind::Deduplicate),
        Some(JobKind::ExtractPrimer),
        Some(JobKind::EvaluateNotes),
        Some(JobKind::Historian),
    ] {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let models = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let checks = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let model_url = format!("http://{}/chat", models.local_addr().unwrap());
                let check_origin = format!("http://{}", checks.local_addr().unwrap());
                let kinds = Rc::new(RefCell::new(Vec::new()));
                let captured = kinds.clone();
                let head_count = Rc::new(Cell::new(0));
                let observed = head_count.clone();
                let stop = CancellationToken::new();
                let model_stop = stop.clone();
                let model_server = tokio::task::spawn_local(async move {
                    loop {
                        let (mut socket, _) = tokio::select! {
                            _ = model_stop.cancelled() => break,
                            result = models.accept() => result.unwrap(),
                        };
                        let request = read(&mut socket).await;
                        let data: Value = serde_json::from_str(
                            request["messages"][1]["content"].as_str().unwrap(),
                        )
                        .unwrap();
                        captured
                            .borrow_mut()
                            .push(data["kind"].as_str().unwrap().to_owned());
                        // 每个付费job都真实完成HTTP后触发协议失败，不能饿死checker。
                        reply(&mut socket, "{\"invalid\":true}".into()).await;
                    }
                });
                let check_stop = stop.clone();
                let check_server = tokio::task::spawn_local(async move {
                    loop {
                        let (mut socket, _) = tokio::select! {
                            _ = check_stop.cancelled() => break,
                            result = checks.accept() => result.unwrap(),
                        };
                        let mut bytes = Vec::new();
                        loop {
                            let mut part = [0; 1024];
                            let n = socket.read(&mut part).await.unwrap();
                            assert!(n > 0);
                            bytes.extend_from_slice(&part[..n]);
                            if bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                                break;
                            }
                        }
                        assert!(bytes.starts_with(b"HEAD "));
                        observed.set(observed.get() + 1);
                        socket.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    ).await.unwrap();
                    }
                });
                let mut config = config(true);
                match disabled {
                    Some(JobKind::Verify) => config.knowledge.jobs.verify = false,
                    Some(JobKind::Deduplicate) => config.knowledge.jobs.deduplicate = false,
                    Some(JobKind::ExtractPrimer) => config.knowledge.jobs.extract_primer = false,
                    Some(JobKind::EvaluateNotes) => config.knowledge.jobs.evaluate_notes = false,
                    Some(JobKind::Historian) => config.knowledge.jobs.historian = false,
                    None => {}
                }
                config.retrieval.conditions.push(
                    serde_json::from_value(json!({
                        "checker": "http_status",
                        "interface": "builtin",
                        "tools": ["http.head"],
                        "http_origins": [check_origin],
                        "timeout_ms": 1000,
                        "interval_ms": 60000,
                    }))
                    .unwrap(),
                );
                let (client, runtime) =
                    boot_with_config(root.path(), model_url, config.clone()).await;
                let snapshot = client.durable_snapshot().await.unwrap();
                let source = runtime
                    .source(&snapshot.sessions[&2].recovery.sources[0].reference)
                    .unwrap();
                let background = KnowledgeBackground::start(
                    runtime.clone(),
                    client.clone(),
                    config.knowledge_settings(),
                    root.path().into(),
                )
                .await
                .unwrap();
                // start已授予maintenance目录，spawn的周期尚未被poll。
                seed_paid_jobs(&runtime);
                let note = runtime
                    .store
                    .write(
                        "maintenance",
                        Draft {
                            kind: EntryKind::Note {
                                session: None,
                                condition: Some(
                                    json!({
                                        "checker": "http_status",
                                        "arguments": {"url": check_origin, "status": "200"},
                                    })
                                    .to_string(),
                                ),
                            },
                            content: "真实HEAD条件检查".into(),
                            sources: vec![source],
                        },
                    )
                    .unwrap();
                until(&client, |_| runtime.maintenance_error().is_some()).await;

                let expected: Vec<_> = [
                    (JobKind::Verify, "Verify"),
                    (JobKind::Deduplicate, "Deduplicate"),
                    (JobKind::ExtractPrimer, "ExtractPrimer"),
                    (JobKind::Historian, "Historian"),
                ]
                .into_iter()
                .filter(|(kind, _)| disabled.as_ref() != Some(kind))
                .map(|(_, name)| name.to_owned())
                .collect();
                assert_eq!(*kinds.borrow(), expected);
                let notes_enabled = disabled != Some(JobKind::EvaluateNotes);
                assert_eq!(head_count.get(), usize::from(notes_enabled));
                assert_eq!(
                    runtime.store.get("maintenance", note.id).unwrap().state,
                    if notes_enabled {
                        EntryState::Ready
                    } else {
                        EntryState::Pending
                    }
                );
                for status in runtime.status().unwrap().jobs {
                    assert_eq!(status.enabled, disabled.as_ref() != Some(&status.kind));
                    if !status.enabled || status.kind == JobKind::EvaluateNotes {
                        assert!(status.last_error.is_none());
                    } else {
                        assert!(status.last_error.is_some());
                    }
                }
                background.shutdown().await.unwrap();
                client.shutdown().await.unwrap();
                client.application().shutdown().await.unwrap();
                stop.cancel();
                model_server.await.unwrap();
                check_server.await.unwrap();
            })
            .await;
    }
}
