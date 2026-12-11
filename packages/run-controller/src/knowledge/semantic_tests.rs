//! 回环HTTP与临时SQLite覆盖生产协议，不访问真实凭据、项目库或付费模型。
use super::semantic::*;
use super::*;
use crate::config::retrieval::{RetrievalConfig, SemanticModel};
use futures_util::FutureExt;
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

async fn request(socket: &mut TcpStream) -> serde_json::Value {
    optional_request(socket)
        .await
        .expect("服务端需要完整HTTP请求")
}

// 总超时可能在写出请求之前关闭连接；仅超时夹具接受该传输结果。
// 其余用例仍经request要求完整请求，避免取消路径放宽正常协议断言。
async fn optional_request(socket: &mut TcpStream) -> Option<serde_json::Value> {
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let n = socket.read(&mut chunk).await.unwrap();
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let size: usize = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + size {
                assert!(
                    !header.to_ascii_lowercase().contains("authorization:")
                );
                return Some(
                    serde_json::from_slice(&bytes[end + 4..end + 4 + size])
                        .unwrap(),
                );
            }
        }
    }
}
async fn response(socket: &mut TcpStream, value: serde_json::Value) {
    let body = value.to_string();
    let header = format!(
        concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n",
            "Content-Length: {}\r\nConnection: close\r\n\r\n"
        ),
        body.len()
    );
    socket.write_all(header.as_bytes()).await.unwrap();
    socket.write_all(body.as_bytes()).await.unwrap();
}
fn embedding_reply(vector: &[f64]) -> serde_json::Value {
    serde_json::json!({
        "model": "embedding-local",
        "data": [{
            "index": 0,
            "embedding": vector,
        }],
        "usage": {"prompt_tokens": 5},
    })
}
fn search_query(text: &str) -> knowledge::SearchQuery {
    knowledge::SearchQuery {
        offset: 0,
        text: text.into(),
        limit: 10,
        visible: vec![],
        selection: knowledge::SearchSelection {
            kinds: None,
            note_scope: Some("scope".into()),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn selected_sources_scope_and_visible_ids_precede_paid_candidate_work() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url =
                format!("http://{}/embeddings", listener.local_addr().unwrap());
            let (runtime, mut semantic) = setup(&url).await;
            let mut rerank = model(&url.replace("embeddings", "rerank"));
            rerank.model = "rerank-local".into();
            semantic.config.rerank = Some(rerank);
            let source = evidence(&runtime);
            // 排除来源先占满旧100条向量候选配额。
            for index in 0..101 {
                runtime
                    .store
                    .write(
                        "reader",
                        knowledge::Draft {
                            kind: knowledge::EntryKind::Note {
                                session: Some(
                                    if index % 2 == 0 {
                                        "scope"
                                    } else {
                                        "foreign"
                                    }
                                    .into(),
                                ),
                                condition: None,
                            },
                            content: format!("needle excluded note {index}"),
                            sources: vec![source.clone()],
                        },
                    )
                    .unwrap();
            }
            let mut ids = Vec::new();
            for content in ["needle already visible", "needle selected memory"]
            {
                ids.push(
                    runtime
                        .store
                        .write(
                            "reader",
                            knowledge::Draft {
                                kind: knowledge::EntryKind::Memory(
                                    knowledge::Category::Architecture,
                                ),
                                content: content.into(),
                                sources: vec![source.clone()],
                            },
                        )
                        .unwrap()
                        .id,
                );
            }
            *runtime.semantic.borrow_mut() = Some(semantic.clone());
            let server = tokio::task::spawn_local(async move {
                for input in ["needle selected memory", "needle", "rerank"] {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    if input == "rerank" {
                        assert_eq!(
                            body["documents"],
                            serde_json::json!(["needle selected memory"])
                        );
                        response(
                            &mut socket,
                            serde_json::json!({
                                "results": [{"index": 0}],
                                "usage": {"total_tokens": 5},
                            }),
                        )
                        .await;
                    } else {
                        assert_eq!(body["input"], input);
                        response(&mut socket, embedding_reply(&[1.0, 0.1]))
                            .await;
                    }
                }
            });
            let mut query = search_query("needle");
            query.limit = 1;
            query.visible = vec![ids[0]];
            query.selection.kinds = Some(vec![knowledge::SearchKind::Memory]);
            let entries = runtime
                .store
                .search("reader", query.clone(), None, None)
                .unwrap()
                .into_iter()
                .map(|hit| hit.entry)
                .collect();
            let crate::runner::Authorization::Pending(rx) = runtime
                .start_semantic(
                    "reader".into(),
                    "reader".into(),
                    query,
                    SearchPage {
                        entries,
                        hits: vec![],
                        next_offset: None,
                    },
                    10,
                )
            else {
                panic!()
            };
            let crate::components::policy::Answer::Knowledge { page } =
                tokio::time::timeout(std::time::Duration::from_secs(5), rx)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
            else {
                panic!()
            };
            assert_eq!(page.entries.len(), 1);
            assert_eq!(page.entries[0].id, ids[1]);
            assert_eq!(
                runtime
                    .store
                    .spending_status(86_400_000, crate::now_ms())
                    .unwrap()
                    .reserved_tokens,
                3072
            );
            server.await.unwrap();
            semantic.application.shutdown().await.unwrap();
        })
        .await;
}
fn model(url: &str) -> SemanticModel {
    SemanticModel {
        provider: "local".into(),
        endpoint: url.into(),
        model: "embedding-local".into(),
        interface: "knowledge.semantic/v1".into(),
        dimensions: 2,
        generation: 1,
        timeout_ms: 2000,
        max_input_bytes: 1024,
        window_ms: 86_400_000,
        window_tokens: 1024 * 100,
        window_money_micros: 1024 * 100,
        price_per_million_micros: 1_000_000,
    }
}

#[tokio::test]
async fn maintenance_and_semantic_requests_consume_one_persistent_project_limit()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url =
                format!("http://{}/embeddings", listener.local_addr().unwrap());
            let (runtime, semantic) = setup(&url).await;
            let mut model = model(&url);
            model.window_tokens = 2048;
            let maintenance = knowledge::MaintenanceConfig {
                enabled: true,
                model: "maintenance".into(),
                window_ms: model.window_ms,
                window_tokens: model.window_tokens,
                max_request_tokens: 1024,
                window_money_micros: Some(model.window_money_micros),
                price_per_million_micros: Some(model.price_per_million_micros),
                ..Default::default()
            };
            runtime
                .store
                .reserve_budget(&maintenance, crate::now_ms())
                .unwrap();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert_eq!(request(&mut socket).await["input"], "first");
                response(&mut socket, embedding_reply(&[1.0, 0.1])).await;
                listener
            });
            semantic
                .embed_checked(
                    &runtime.store,
                    &model,
                    "first".into(),
                    CancellationToken::new(),
                    || Ok(()),
                )
                .await
                .unwrap();
            assert!(matches!(
                semantic
                    .embed_checked(
                        &runtime.store,
                        &model,
                        "over limit".into(),
                        CancellationToken::new(),
                        || Ok(())
                    )
                    .await,
                Err(Error::Knowledge(knowledge::Error::Budget))
            ));
            let listener = server.await.unwrap();
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    listener.accept()
                )
                .await
                .is_err()
            );
            assert_eq!(
                runtime
                    .store
                    .spending_status(model.window_ms, crate::now_ms())
                    .unwrap()
                    .reserved_tokens,
                2048
            );
            semantic.application.shutdown().await.unwrap();
        })
        .await;
}
async fn setup(url: &str) -> (KnowledgeRuntime, SemanticRuntime) {
    let runtime = KnowledgeRuntime::open(
        Path::new(":memory:"),
        knowledge::ProjectIdentity {
            repository: "test".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    crate::components::model_budget::install(&application, Some(1))
        .await
        .unwrap();
    let provider: ProviderConfig = serde_json::from_value(serde_json::json!({
        "name": "local",
        "adapter": crate::components::adapter::OPENAI,
        "endpoint": url,
        "api_key_env": null,
        "max_concurrent": 1,
        "models": [
            {
                "name": "embedding-local",
                "model": "embedding-local",
                "context_length": 4096,
                "output_reserve": 1024,
            },
            {
                "name": "rerank-local",
                "model": "rerank-local",
                "context_length": 4096,
                "output_reserve": 1024,
            },
        ],
    }))
    .unwrap();
    application
        .install::<crate::components::provider_budget::ProviderBudget>(
            crate::components::provider_budget::ProviderBudgetInputs {
                slots: RefCell::new(BTreeMap::from([(
                    "local".into(),
                    Arc::new(tokio::sync::Semaphore::new(1)),
                )])),
            },
        )
        .await
        .unwrap();
    crate::network_audit::ensure(&application).await.unwrap();
    application
        .install::<SemanticProvider>(SemanticProviderInputs {
            application: application.clone(),
            providers: vec![provider],
        })
        .await
        .unwrap();
    let semantic = SemanticRuntime {
        application,
        config: RetrievalConfig {
            embedding: Some(model(url)),
            ..Default::default()
        },
    };
    (runtime, semantic)
}
fn evidence(runtime: &KnowledgeRuntime) -> knowledge::SourceRef {
    runtime
        .authority
        .searchers
        .borrow_mut()
        .insert("reader".into());
    let source = knowledge::SourceRef {
        project: runtime.project.clone(),
        session: "test".into(),
        message: "1".into(),
        part: None,
        call: None,
        revision: 1,
        digest: "fixture".into(),
    };
    let original = knowledge::Original {
        source: source.clone(),
        owner: "test".into(),
        task: None,
        payload: "fixture".into(),
        search_text: "fixture".into(),
        dependencies: vec![],
    };
    runtime.store.index_original(&original).unwrap();
    runtime.register(original).unwrap();
    runtime
        .authority
        .grants
        .borrow_mut()
        .insert("reader".into(), BTreeSet::from([source.clone()]));
    source
}

#[test]
fn visible_ids_do_not_hide_new_revisions_or_bypass_current_authority() {
    let runtime = KnowledgeRuntime::open(
        Path::new(":memory:"),
        knowledge::ProjectIdentity {
            repository: "test".into(),
            scope: "repository".into(),
        },
    )
    .unwrap();
    let source = evidence(&runtime);
    let draft = knowledge::Draft {
        kind: knowledge::EntryKind::Memory(knowledge::Category::Architecture),
        content: "same content".into(),
        sources: vec![source],
    };
    let first = runtime.store.write("reader", draft.clone()).unwrap();
    let second = runtime.store.write("reader", draft.clone()).unwrap();
    assert_eq!(
        runtime.visible_ids("reader", std::slice::from_ref(&first)),
        vec![first.id]
    );
    let updated = runtime
        .store
        .update("reader", first.id, first.revision, draft)
        .unwrap();
    assert!(
        runtime
            .visible_ids("reader", std::slice::from_ref(&first))
            .is_empty()
    );
    assert_eq!(
        runtime.visible_ids("reader", std::slice::from_ref(&updated)),
        vec![first.id]
    );
    assert_ne!(first.id, second.id);
    runtime.authority.grants.borrow_mut().remove("reader");
    assert!(runtime.visible_ids("reader", &[updated, second]).is_empty());
}
#[tokio::test]
async fn semantic_search_uses_real_embedding_then_rerank_and_persistent_admission()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/v1/embeddings",
                listener.local_addr().unwrap()
            );
            let (runtime, mut semantic) = setup(&url).await;
            let mut rerank = model(&url.replace("embeddings", "rerank"));
            rerank.model = "rerank-local".into();
            semantic.config.rerank = Some(rerank);
            let source = evidence(&runtime);
            for text in ["alpha architecture", "beta implementation"] {
                runtime
                    .store
                    .write(
                        "reader",
                        knowledge::Draft {
                            kind: knowledge::EntryKind::Memory(
                                knowledge::Category::Architecture,
                            ),
                            content: text.into(),
                            sources: vec![source.clone()],
                        },
                    )
                    .unwrap();
            }
            *runtime.semantic.borrow_mut() = Some(semantic.clone());
            let server = tokio::task::spawn_local(async move {
                for index in 0..4 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    assert!(body.get("messages").is_none());
                    if index == 3 {
                        assert_eq!(body["model"], "rerank-local");
                        assert_eq!(
                            body["documents"].as_array().unwrap().len(),
                            2
                        );
                        response(
                            &mut socket,
                            serde_json::json!({
                                "results": [{"index": 1}, {"index": 0}],
                                "usage": {"total_tokens": 10},
                            }),
                        )
                        .await;
                    } else {
                        assert_eq!(body["model"], "embedding-local");
                        assert_eq!(body["dimensions"], 2);
                        response(&mut socket, embedding_reply(&[1.0, 0.1]))
                            .await;
                    }
                }
            });
            let authorization = runtime.start_semantic(
                "reader".into(),
                "reader".into(),
                search_query("unmatched"),
                SearchPage {
                    entries: vec![],
                    hits: vec![],
                    next_offset: None,
                },
                10,
            );
            let crate::runner::Authorization::Pending(rx) = authorization
            else {
                panic!()
            };
            let answer = rx.await.unwrap().unwrap();
            let crate::components::policy::Answer::Knowledge { page } = answer
            else {
                panic!()
            };
            assert_eq!(page.entries.len(), 2);
            assert_eq!(page.entries[0].content, "beta implementation");
            assert_eq!(
                runtime
                    .store
                    .spending_status(86_400_000, crate::now_ms())
                    .unwrap()
                    .reserved_tokens,
                4096
            );
            server.await.unwrap();
            semantic.application.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn embedding_dimension_timeout_cancel_and_budget_errors_are_observable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url =
                format!("http://{}/embeddings", listener.local_addr().unwrap());
            let (runtime, semantic) = setup(&url).await;
            let config = model(&url);
            let (cancel_ready, cancel_received) =
                tokio::sync::oneshot::channel();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                request(&mut socket).await;
                response(&mut socket, embedding_reply(&[1.0])).await;
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let Some(body) = optional_request(&mut socket).await else {
                        // 30ms总超时关闭尚未写完的连接也是有效回收。
                        continue;
                    };
                    let cancelling = body["input"] == "cancel-fixture";
                    if cancelling {
                        cancel_ready.send(()).unwrap();
                        let mut byte = [0];
                        assert_eq!(
                            socket.read(&mut byte).await.unwrap(),
                            0,
                            "取消必须关闭真实socket"
                        );
                        break;
                    }
                    assert_eq!(body["input"], "timeout-fixture");
                    let mut byte = [0];
                    assert_eq!(
                        socket.read(&mut byte).await.unwrap(),
                        0,
                        "取消必须关闭真实socket"
                    );
                }
            });
            let error = semantic
                .embed(
                    &runtime.store,
                    &config,
                    "fixture".into(),
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert!(matches!(error, Error::Protocol(_)));
            let mut timed = config.clone();
            timed.timeout_ms = 30;
            let error = semantic
                .embed(
                    &runtime.store,
                    &timed,
                    "timeout-fixture".into(),
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                Error::Knowledge(knowledge::Error::Timeout { millis: 30, .. })
            ));
            let cancel = CancellationToken::new();
            let stopping = cancel.clone();
            tokio::task::spawn_local(async move {
                cancel_received.await.unwrap();
                stopping.cancel();
            });
            assert_eq!(
                semantic
                    .embed(
                        &runtime.store,
                        &config,
                        "cancel-fixture".into(),
                        cancel
                    )
                    .await
                    .unwrap_err(),
                Error::Cancelled
            );
            let mut denied = config.clone();
            denied.window_money_micros = 0;
            assert_eq!(
                semantic
                    .embed(
                        &runtime.store,
                        &denied,
                        "fixture".into(),
                        CancellationToken::new()
                    )
                    .await
                    .unwrap_err(),
                Error::Knowledge(knowledge::Error::Budget)
            );
            server.await.unwrap();
            semantic.application.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn queued_semantic_request_rechecks_authority_before_sending_any_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/embeddings", listener.local_addr().unwrap());
            let (runtime, semantic) = setup(&url).await;
            let source = evidence(&runtime);
            let entry = runtime
                .store
                .write(
                    "reader",
                    knowledge::Draft {
                        kind: knowledge::EntryKind::Memory(knowledge::Category::Architecture),
                        content: "revoked secret".into(),
                        sources: vec![source],
                    },
                )
                .unwrap();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let app = semantic.application.clone();
            let holder = tokio::task::spawn_local(async move {
                crate::components::model::with_provider_budget(
                    &app,
                    "local",
                    "chat-model",
                    CancellationToken::new(),
                    async {
                        started.send(()).unwrap();
                        resume.await.unwrap();
                        Ok(())
                    },
                )
                .await
                .unwrap();
            });
            ready.await.unwrap();
            let config = model(&url);
            let work = semantic.embed_checked(
                &runtime.store,
                &config,
                entry.content.clone(),
                CancellationToken::new(),
                || {
                    runtime.store.get("reader", entry.id).map_err(bridge)?;
                    Ok(())
                },
            );
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => panic!("Provider槽仍被占用：{result:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {},
            }
            runtime.authority.grants.borrow_mut().remove("reader");
            release.send(()).unwrap();
            assert_eq!(
                work.await.unwrap_err(),
                Error::Knowledge(knowledge::Error::Denied)
            );
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
                    .await
                    .is_err()
            );
            holder.await.unwrap();
            semantic.application.shutdown().await.unwrap();
            assert_eq!(semantic.application.executor().live_endpoints(), 0);
        })
        .await;
}

#[tokio::test]
async fn in_flight_semantic_results_cannot_publish_after_update_delete_or_revocation()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            for action in ["update", "delete", "revoke", "search_only"] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!(
                    "http://{}/embeddings",
                    listener.local_addr().unwrap()
                );
                let (runtime, semantic) = setup(&url).await;
                let source = evidence(&runtime);
                let draft = knowledge::Draft {
                    kind: knowledge::EntryKind::Memory(
                        knowledge::Category::Architecture,
                    ),
                    content: "old revision".into(),
                    sources: vec![source.clone()],
                };
                let entry =
                    runtime.store.write("reader", draft.clone()).unwrap();
                *runtime.semantic.borrow_mut() = Some(semantic.clone());
                let (observed, started) = tokio::sync::oneshot::channel();
                let (release, resume) = tokio::sync::oneshot::channel();
                let mut server = tokio::task::spawn_local(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let body = request(&mut socket).await;
                    assert_eq!(body["input"], "old revision");
                    observed.send(()).unwrap();
                    resume.await.unwrap();
                    response(&mut socket, embedding_reply(&[1.0, 0.1])).await;
                });
                let crate::runner::Authorization::Pending(mut answer) = runtime
                    .start_semantic(
                        "reader".into(),
                        "reader".into(),
                        search_query("unmatched"),
                        SearchPage {
                            entries: vec![],
                            hits: vec![],
                            next_offset: None,
                        },
                        10,
                    )
                else {
                    panic!()
                };
                // 捕获断言展开，先排空回环服务再传播失败。
                let mut server_drained = false;
                let outcome = std::panic::AssertUnwindSafe(
                    tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        async {
                            tokio::select! {
                                biased;
                                result = &mut answer => {
                                    panic!(
                                        "{action}：服务连接前语义工作结束：{result:?}"
                                    );
                                }
                                result = started => result.unwrap(),
                            }
                            match action {
                                "update" => {
                                    runtime
                                        .store
                                        .update(
                                            "reader",
                                            entry.id,
                                            entry.revision,
                                            draft,
                                        )
                                        .unwrap();
                                }
                                "delete" => {
                                    runtime.forget_source(&source).unwrap();
                                }
                                "revoke" => {
                                    runtime
                                        .authority
                                        .grants
                                        .borrow_mut()
                                        .remove("reader");
                                }
                                "search_only" => {
                                    runtime
                                        .authority
                                        .searchers
                                        .borrow_mut()
                                        .remove("reader");
                                }
                                _ => unreachable!(),
                            }
                            release.send(()).unwrap();
                            assert!(
                                matches!(
                                    answer.await.unwrap(),
                                    Err(Error::Knowledge(_))
                                ),
                                "{action}"
                            );
                            let result = (&mut server).await;
                            server_drained = true;
                            result.unwrap();
                        },
                    ),
                )
                .catch_unwind()
                .await;
                if !server_drained {
                    server.abort();
                    let _ = server.await;
                }
                semantic.application.shutdown().await.unwrap();
                assert_eq!(semantic.application.executor().live_endpoints(), 0);
                match outcome {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        panic!("{action}：语义夹具等待超时：{error}");
                    }
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
        })
        .await;
}
