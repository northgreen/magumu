//! 本地回环现象校验受管生成、重试屏障、显式错误与终态顺序。
mod support;
use magumu_agent::FailureKind;
use magumu_agent::model::{ModelEvent, StopReason};
use support::*;

#[tokio::test]
async fn chat_retry_preserves_frozen_request_and_admits_every_send() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let text = root.path().file_name().unwrap().to_string_lossy();
            let (endpoint, listener) = listener().await;
            let body = chat(&text);
            let server = tokio::task::spawn_local(serve(
                listener,
                vec![
                    Reply {
                        status: 503,
                        body: "{}".into(),
                        missing: 0,
                    },
                    Reply {
                        status: 200,
                        body,
                        missing: 0,
                    },
                ],
            ));
            let harness = Harness::new(provider(endpoint, false)).await;
            let frozen = request(text.to_string());
            let original = frozen.clone();
            harness.generate(frozen.clone()).await.unwrap();
            assert_eq!(frozen, original);
            assert_eq!(*harness.attempts.borrow(), [1, 2]);
            let requests = server.await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0], requests[1]);
            {
                let events = harness.events.borrow();
                assert!(events.iter().any(|event| {
                    matches!(event, ModelEvent::Delta(value) if value == &*text)
                }));
                assert!(
                    matches!(events.last(), Some(ModelEvent::Finish(finish))
                if finish.reason == StopReason::Stop)
                );
            }
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn usage_snapshot_latches_replay_boundary_before_transport_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (endpoint, listener) = listener().await;
            let body = format!(
                "data: {}\n\n",
                serde_json::json!({
                    "usage": {"prompt_tokens": 32, "completion_tokens": 4,
                        "prompt_tokens_details": {"cached_tokens": 0}}
                })
            );
            let server = tokio::task::spawn_local(serve(
                listener,
                vec![Reply {
                    status: 200,
                    body,
                    missing: 16,
                }],
            ));
            let harness = Harness::new(provider(endpoint, false)).await;
            let error = harness
                .generate(request(root.path().display().to_string()))
                .await
                .unwrap_err();
            assert_eq!(error.domain, "model");
            assert_eq!(error.code, "ModelTransport");
            assert_eq!(*harness.attempts.borrow(), [1]);
            {
                let events = harness.events.borrow();
                assert!(
                    matches!(events.first(), Some(ModelEvent::Usage(usage))
                if usage.cache_read == Some(0) && usage.cache_write.is_none())
                );
                assert!(
                    !events.iter().any(|event| {
                        matches!(event, ModelEvent::Finish(_))
                    })
                );
            }
            server.await.unwrap();
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn responses_replay_keeps_items_summary_and_finish_last() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let text = root.path().file_name().unwrap().to_string_lossy();
            let (endpoint, listener) = listener().await;
            let items = serde_json::json!([
                {"id": "reasoning", "type": "reasoning",
                    "encrypted_content": text,
                    "summary": [{"type": "summary_text", "text": text}]},
                {"id": "message", "type": "message", "role": "assistant",
                    "status": "completed", "content": [
                        {"type": "output_text", "text": text, "annotations": []}
                    ]}
            ]);
            let body = format!(
                "data: {}\n\n",
                serde_json::json!({
                    "type": "response.completed", "response": {
                        "status": "completed", "output": items,
                        "usage": {"input_tokens": 40, "output_tokens": 8,
                            "output_tokens_details": {"reasoning_tokens": 2}}
                    }
                })
            );
            let server = tokio::task::spawn_local(serve(
                listener,
                vec![Reply {
                    status: 200,
                    body,
                    missing: 0,
                }],
            ));
            let harness = Harness::new(provider(endpoint, true)).await;
            harness.generate(request(text.to_string())).await.unwrap();
            {
                let events = harness.events.borrow();
                let replay = events
                    .iter()
                    .find_map(|event| match event {
                        ModelEvent::Replay(replay) => Some(replay),
                        _ => None,
                    })
                    .unwrap();
                let value = replay.value.clone().into_json().unwrap();
                assert_eq!(value["items"], items);
                assert_eq!(value["summary"], serde_json::json!([text]));
                assert!(!format!("{replay:?}").contains(text.as_ref()));
                assert!(
                    matches!(events.last(), Some(ModelEvent::Finish(finish))
                if finish.raw_reason.as_deref() == Some("completed"))
                );
            }
            server.await.unwrap();
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn unknown_and_error_responses_events_are_explicit_failures() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (event, expected) in [
                ("response.unrecognized", "Protocol"),
                ("error", "ModelIncomplete"),
            ] {
                let root = tempfile::tempdir().unwrap();
                let (endpoint, listener) = listener().await;
                let body =
                    format!("data: {}\n\n", serde_json::json!({"type": event}));
                let server = tokio::task::spawn_local(serve(
                    listener,
                    vec![Reply {
                        status: 200,
                        body,
                        missing: 0,
                    }],
                ));
                let harness = Harness::new(provider(endpoint, true)).await;
                let error = harness
                    .generate(request(root.path().display().to_string()))
                    .await
                    .unwrap_err();
                assert_eq!(error.code, expected);
                assert_eq!(*harness.attempts.borrow(), [1]);
                assert!(
                    !harness
                        .events
                        .borrow()
                        .iter()
                        .any(|event| { matches!(event, ModelEvent::Call(_)) })
                );
                server.await.unwrap();
                harness.close().await;
            }
        })
        .await;
}
#[tokio::test]
async fn required_audit_rejects_before_http_when_store_is_unavailable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let occupied = root.path().join("occupied");
            std::fs::write(
                &occupied,
                root.path().as_os_str().as_encoded_bytes(),
            )
            .unwrap();
            let (endpoint, listener) = listener().await;
            let settings = magumu_model::network_audit::Settings {
                mode: magumu_model::network_audit::Mode::Required,
                ..Default::default()
            };
            let harness = Harness::audited(
                provider(endpoint, false),
                Some((settings, occupied)),
            )
            .await;
            let error = harness
                .generate(request(root.path().display().to_string()))
                .await
                .unwrap_err();
            assert_eq!(error.code, "NetworkAuditBeforeSend");
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(20),
                    listener.accept()
                )
                .await
                .is_err()
            );
            harness.close().await;
        })
        .await;
}
#[tokio::test]
async fn response_header_timeout_preserves_explicit_phase() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (endpoint, listener) = listener().await;
            let server = tokio::task::spawn_local(async move {
                let (socket, _) = listener.accept().await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                drop(socket);
            });
            let mut settings = provider(endpoint, false);
            settings.timeouts.response_headers_ms = Some(10);
            settings.retry.max_attempts = Some(1);
            let harness = Harness::new(settings).await;
            let error = harness
                .generate(request(root.path().display().to_string()))
                .await
                .unwrap_err();
            assert!(matches!(error.kind, FailureKind::Timeout { ref phase }
            if phase == "response_headers"));
            assert_eq!(error.code, "ModelTimeout");
            server.await.unwrap();
            harness.close().await;
        })
        .await;
}
