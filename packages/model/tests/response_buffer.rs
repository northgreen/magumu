//! 真实本地SSE回归：失败缓冲落盘、未知事件、脱敏与容量缺口。
mod support;

use magumu_agent::execution::FailureKind;
use magumu_agent::model::ModelEvent;
use magumu_model::network_audit::{
    CaptureMode, CaptureSettings, Client, Direction, Outcome, Purpose, Settings,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::{Harness, Reply, listener, provider, request, serve};

fn frame(value: Value) -> String {
    format!("data: {value}\n\n")
}

fn settings(enabled: bool, mode: CaptureMode) -> Settings {
    Settings {
        capture: CaptureSettings {
            enabled,
            mode,
            purposes: vec![Purpose::Responses],
            max_bytes: 262144,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 按分页顺序还原响应，确保验证的是持久化后的内容。
async fn response_body(client: &Client, id: u64) -> (String, CaptureMode) {
    let mut body = String::new();
    let mut mode = CaptureMode::Body;
    let mut index = 0;
    loop {
        let page = client.body(id, index).await.unwrap();
        if let Some(part) = page.part
            && matches!(part.direction, Direction::Response)
        {
            body.push_str(&part.json);
            mode = part.mode;
        }
        let Some(next) = page.next else {
            return (body, mode);
        };
        index = next;
    }
}

async fn exchange(
    body: String,
    missing: usize,
    settings: Settings,
) -> (Result<(), FailureKind>, Value, bool, Vec<ModelEvent>) {
    exchange_protocol(body, missing, settings, true).await
}

async fn exchange_protocol(
    body: String,
    missing: usize,
    settings: Settings,
    responses: bool,
) -> (Result<(), FailureKind>, Value, bool, Vec<ModelEvent>) {
    let root = tempfile::tempdir().unwrap();
    let audit = root.path().join("audit");
    let (endpoint, listener) = listener().await;
    let server = tokio::task::spawn_local(serve(
        listener,
        vec![Reply {
            status: 200,
            body,
            missing,
        }],
    ));
    let h = Harness::audited(
        provider(endpoint, responses),
        Some((settings, audit.clone())),
    )
    .await;
    let result = h.generate(request("buffer-test".into())).await;
    assert_eq!(server.await.unwrap().len(), 1);
    assert_eq!(*h.attempts.borrow(), [1]);
    let events = h.events.borrow().clone();
    let client = Client::new(h.app.clone());
    let page = client.page(0, 10).await.unwrap();
    assert_eq!(page.records.len(), 1);
    let record = &page.records[0];
    assert!(record.finished_ms.is_some());
    if result.is_err() {
        assert!(matches!(
            record.outcome,
            Some(Outcome::Protocol) | Some(Outcome::Transport)
        ));
    }
    let (body, _) = response_body(&client, record.id).await;
    let gap = record.content_gap;
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).unwrap()
    };
    // 读盘校验与API检视分别覆盖实际落盘和分页装配。
    let parts = audit.join("bodies").join(record.id.to_string());
    if !value.is_null() {
        assert!(std::fs::read_dir(parts).unwrap().next().is_some());
    }
    h.close().await;
    (result.map_err(|error| error.kind), value, gap, events)
}

fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(future));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]
    #[test]
    fn unknown_event_failure_preserves_order_and_redacts_secrets(
        name in "[a-z]{3,12}",
        text in "[a-zA-Z图文]{1,30}",
    ) {
        run(async move {
            let secret = format!("private-{name}-credential");
            let kind = format!("foreign.{name}");
            let first = json!({"type": "response.created",
                "authorization": secret});
            let bad = json!({"type": kind, "message": secret,
                "detail": text});
            let body = format!("{}{}", frame(first), frame(bad));
            let (result, value, gap, events) = exchange(
                body, 0, settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert!(events.is_empty());
            let response = &value["response"];
            assert_eq!(response["completed"], false);
            assert_eq!(response["truncated"], false);
            assert_eq!(response["buffer"][0]["type"],
                "response.created");
            assert_eq!(response["buffer"][1]["type"], kind);
            assert_eq!(response["buffer"][1]["detail"], text);
            assert!(!value.to_string().contains(&secret));
        });
    }

    #[test]
    fn interrupted_streams_keep_complete_prefix(
        text in "[a-zA-Z图文]{1,30}",
        transport in any::<bool>(),
    ) {
        run(async move {
            let body = frame(json!({
                "type": "response.output_text.delta",
                "output_index": 0,
                "content_index": 0,
                "delta": text,
            }));
            let (result, value, gap, events) = exchange(
                body, usize::from(transport) * 10,
                settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(if transport {
                FailureKind::Provider
            } else {
                FailureKind::Protocol
            }));
            assert!(gap);
            assert_eq!(value["response"]["completed"], false);
            assert_eq!(value["response"]["buffer"][0]["delta"],
                "[EXCLUDED_FRAGMENT]");
            assert!(events.iter().all(|event| !matches!(event,
                ModelEvent::Call(_) | ModelEvent::Finish(_))));
        });
    }

    #[test]
    fn disabled_capture_keeps_only_failure_metadata(
        name in "[a-z]{1,12}",
    ) {
        run(async move {
            let body = frame(json!({"type": format!("foreign.{name}")}));
            let (result, value, _, _) = exchange(
                body, 0, settings(false, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(value.is_null());
        });
    }

    #[test]
    fn partial_tool_arguments_do_not_hide_the_failing_event(
        name in "[a-z]{3,12}",
    ) {
        run(async move {
            let secret = format!("private-{name}-password");
            let added = json!({"type": "response.output_item.added",
                "output_index": 0, "item": {"type": "function_call",
                    "id": "generated", "call_id": "generated",
                    "name": "generated", "arguments": ""}});
            let delta = json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0,
                "item_id": "generated",
                "delta": format!("{{\"password\":\"{secret}"),
            });
            let bad = json!({"type": format!("foreign.{name}")});
            let body = format!("{}{}{}",
                frame(added), frame(delta), frame(bad));
            let (result, value, gap, events) = exchange(
                body, 0, settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert!(events.is_empty());
            let frames = value["response"]["buffer"].as_array().unwrap();
            assert_eq!(frames.len(), 3);
            assert_eq!(frames[0]["item"]["arguments"]["incomplete"], true);
            assert_eq!(frames[1]["delta"], "[EXCLUDED_FRAGMENT]");
            assert_eq!(frames[2]["type"], format!("foreign.{name}"));
            assert!(!value.to_string().contains(&secret));
        });
    }

    #[test]
    fn overflow_and_malformed_json_preserve_prefix(
        name in "[a-z]{1,12}",
        overflow in any::<bool>(),
    ) {
        run(async move {
            let prefix = frame(json!({"type": "response.created"}));
            let tail = if overflow {
                frame(json!({"type": "response.metadata",
                    "detail": name.repeat(65536 / name.len() + 1)}))
            } else {
                "data: {broken JSON}\n\n".into()
            };
            let (result, value, gap, _) = exchange(
                format!("{prefix}{tail}"), 0,
                settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert_eq!(value["response"]["truncated"], true);
            let frames = value["response"]["buffer"].as_array().unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0]["type"], "response.created");
        });
    }

    #[test]
    fn successful_streams_keep_body_or_extension_snapshot(
        text in "[a-zA-Z图文]{1,30}",
        extension in any::<bool>(),
    ) {
        run(async move {
            let terminal = frame(json!({"type": "response.completed",
                "response": {"status": "completed", "output": [{
                    "type": "message", "id": "generated",
                    "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": text}]
                }]}}));
            let body = if extension {
                format!("{}{}", frame(json!({
                    "type": "response.metadata", "detail": text,
                })), terminal)
            } else {
                terminal
            };
            let (result, value, gap, events) = exchange(
                body, 0, settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Ok(()));
            assert_eq!(gap, extension);
            if extension {
                assert_eq!(value["response"]["completed"], true);
                assert_eq!(value["response"]["truncated"], false);
                assert_eq!(value["response"]["buffer"][0]["type"],
                    "response.metadata");
            } else {
                assert_eq!(value["response"]["output"][0]
                    ["content"][0]["text"], text);
                assert!(value["response"].get("buffer").is_none());
            }
            assert!(matches!(events.last(), Some(ModelEvent::Finish(_))));
        });
    }

    #[test]
    fn nested_json_fragments_use_the_same_exclusions(
        secret in "private-[a-z]{8,16}-credential",
    ) {
        run(async move {
            let nested = json!({"delta": format!("{{\"password\":\"{secret}"),
                "arguments": ""}).to_string();
            let body = format!("{}{}", frame(json!({
                "type": "response.created", "detail": nested,
            })), frame(json!({"type": "foreign.event"})));
            let (result, value, gap, _) = exchange(
                body, 0, settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert!(!value.to_string().contains(&secret));
            let detail: Value = serde_json::from_str(
                value["response"]["buffer"][0]["detail"].as_str().unwrap(),
            ).unwrap();
            assert_eq!(detail["delta"], "[EXCLUDED_FRAGMENT]");
            assert_eq!(detail["arguments"]["incomplete"], true);
            assert_eq!(value["response"]["buffer"][1]["type"],
                "foreign.event");
        });
    }

    #[test]
    fn complete_arguments_and_opaque_items_remain_protected(
        text in "[a-z]{1,20}",
        secret in "private-[a-z]{8,16}-credential",
    ) {
        run(async move {
            let tool = json!({"type": "response.output_item.added",
                "output_index": 0, "item": {"id": "generated",
                    "type": "function_call", "arguments": json!({
                        "password": secret, "input": text,
                    }).to_string()}});
            let opaque = json!({"type": "response.output_item.added",
                "output_index": 1, "item": {"id": "reasoning",
                    "type": "reasoning", "encrypted_content": secret}});
            let body = format!("{}{}{}", frame(tool), frame(opaque),
                frame(json!({"type": "foreign.event"})));
            let (result, value, gap, _) = exchange(
                body, 0, settings(true, CaptureMode::Body),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert!(!value.to_string().contains(&secret));
            let frames = &value["response"]["buffer"];
            assert_eq!(frames[0]["item"]["arguments"]["input"], text);
            assert_eq!(frames[0]["item"]["arguments"]["password"],
                "[REDACTED]");
            assert_eq!(frames[1]["item"], "[EXCLUDED]");
        });
    }

    #[test]
    fn structure_capture_still_hides_all_strings(
        name in "[a-z]{1,12}",
    ) {
        run(async move {
            let body = frame(json!({"type": format!("foreign.{name}")}));
            let (result, value, gap, _) = exchange(
                body, 0, settings(true, CaptureMode::Structure),
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            assert_eq!(value["type"], "[REDACTED]");
            assert!(value.get("response").is_none());
        });
    }

    #[test]
    fn chat_failures_keep_a_protocol_compatible_snapshot(
        text in "[a-z]{1,20}",
    ) {
        run(async move {
            let prefix = frame(json!({"choices": [{
                "delta": {"content": text},
            }]}));
            let mut capture = settings(true, CaptureMode::Body);
            capture.capture.purposes = vec![Purpose::Chat];
            let (result, value, gap, events) = exchange_protocol(
                format!("{prefix}data: {{broken JSON}}\n\n"),
                0, capture, false,
            ).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(gap);
            let buffer = &value["choices"][0]["response_buffer"];
            assert_eq!(buffer["completed"], false);
            assert_eq!(buffer["truncated"], true);
            assert_eq!(buffer["buffer"][0]["choices"][0]["delta"],
                "[EXCLUDED_FRAGMENT]");
            assert!(events.iter().all(|event| !matches!(event,
                ModelEvent::Call(_) | ModelEvent::Finish(_))));
        });
    }
}
