//! T-283：扩展事件旁路、可信终态与非法结构的真实本地 SSE 属性回归。
mod support;
use magumu_agent::execution::FailureKind;
use magumu_agent::model::{ModelEvent, StopReason};
use proptest::prelude::*;
use serde_json::{Value, json};
use support::{Harness, Reply, listener, provider, request, serve};

fn frame(value: Value) -> String {
    format!("event: {}\r\ndata: {value}\r\n\r\n", value["type"])
}
fn completed(text: &str) -> Value {
    json!({"type": "response.completed", "response": {
        "status": "completed", "output": [{
            "type": "message", "id": "msg_generated", "role": "assistant",
            "status": "completed", "content": [{
                "type": "output_text", "text": text
            }]
        }]
    }})
}
async fn exchange(body: String) -> (Result<(), FailureKind>, Vec<ModelEvent>) {
    let (endpoint, listener) = listener().await;
    let server = tokio::task::spawn_local(serve(
        listener,
        vec![Reply {
            status: 200,
            body,
            missing: 0,
        }],
    ));
    let h = Harness::new(provider(endpoint, true)).await;
    let result = h.generate(request("extension-property".into())).await;
    let events = h.events.borrow().clone();
    assert_eq!(*h.attempts.borrow(), [1]);
    assert_eq!(server.await.unwrap().len(), 1);
    h.close().await;
    (result.map_err(|error| error.kind), events)
}
fn extensions(names: &[String]) -> String {
    names
        .iter()
        .map(|name| {
            frame(json!({
                "type": format!("response.extension_{name}.delta"),
                "extra": {"arbitrary": name}
            }))
        })
        .collect()
}
fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(future));
}

#[test]
fn rejected_event_diagnostic_is_bounded_escaped_and_redacted() {
    run(async {
        let secret = "RESPONSES_EVENT_DIAGNOSTIC_CREDENTIAL_2026";
        magumu_model::credentials::protect_source(Some(
            &magumu_model::credentials::CredentialSource::Literal(
                secret.into(),
            ),
        ))
        .unwrap();
        let kind = format!("foreign.{secret}\n{}", "界".repeat(2000));
        let (endpoint, listener) = listener().await;
        let server = tokio::task::spawn_local(serve(
            listener,
            vec![Reply {
                status: 200,
                body: frame(json!({"type": kind})),
                missing: 0,
            }],
        ));
        let h = Harness::new(provider(endpoint, true)).await;
        let failure =
            h.generate(request("diagnostic".into())).await.unwrap_err();
        let error = magumu_model::Failure::from_call_failure(&failure).unwrap();
        let magumu_model::Failure::Protocol(detail) = error else {
            panic!("必须保留Protocol错误类型");
        };
        assert!(detail.contains("foreign.[REDACTED]\\n"), "{detail}");
        assert!(detail.contains(&format!("bytes={}", kind.len())));
        assert!(detail.len() < 600);
        assert!(!detail.contains(secret));
        assert!(!detail.contains('\n'));
        assert!(h.events.borrow().is_empty());
        assert_eq!(server.await.unwrap().len(), 1);
        h.close().await;
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn extension_events_preserve_text_and_require_completed(
        names in prop::collection::vec("[a-z][a-z0-9_]{0,12}", 1..8),
        text in "[a-zA-Z图文]{1,30}",
        ancillary in prop::sample::select(vec![
            "response.output_text.annotation.added",
            "response.web_search_call.in_progress",
            "response.file_search_call.completed",
        ]),
    ) {
        run(async move {
            let prefix = format!("{}{}", extensions(&names),
                frame(json!({"type": ancillary})));
            let delta = frame(json!({"type": "response.output_text.delta",
                "output_index": 0, "content_index": 0, "delta": text}));
            let (result, events) = exchange(format!(
                "{prefix}{delta}{}", frame(completed(&text))
            )).await;
            assert_eq!(result, Ok(()));
            let actual: String = events.iter().filter_map(|event| {
                if let ModelEvent::Delta(text) = event {
                    Some(text.as_str())
                } else { None }
            }).collect();
            assert_eq!(actual, text);
            assert!(matches!(events.last(), Some(ModelEvent::Finish(end))
                if end.reason == StopReason::Stop));
            let (result, events) = exchange(prefix).await;
            assert_eq!(result, Err(FailureKind::Protocol));
            assert!(events.is_empty());
        });
    }
    #[test]
    fn extension_events_preserve_explicit_failures_and_tool_gate(
        names in prop::collection::vec("[a-z]{1,12}", 1..5),
        reason in prop::sample::select(vec![
            "max_output_tokens", "content_filter", "generated_reason"
        ]),
    ) {
        run(async move {
            for terminal in [
                json!({"type": "error", "code": "server_error",
                    "message": "generated failure", "param": null}),
                json!({"type": "response.failed", "response": {
                    "status": "failed", "error": {"code": "server_error",
                        "message": "generated failure"}, "output": []}}),
                json!({"type": "response.incomplete", "response": {
                    "status": "incomplete", "incomplete_details": {
                        "reason": reason}, "output": []}}),
            ] {
                let tool = frame(json!({"type": "response.output_item.done",
                    "output_index": 0, "item": {"type": "function_call",
                        "id": "fc_generated", "call_id": "call_generated",
                        "name": "generated", "arguments": "{}",
                        "status": "completed"}}));
                let (result, events) = exchange(format!(
                    "{}{tool}{}", extensions(&names), frame(terminal)
                )).await;
                assert_eq!(result, Err(FailureKind::Provider));
                assert!(events.iter().all(|event| !matches!(event,
                    ModelEvent::Call(_) | ModelEvent::Replay(_))));
            }
        });
    }
    #[test]
    fn malformed_events_and_terminal_conflicts_remain_protocol_errors(
        name in "[a-z]{1,16}",
        bad_type in prop::sample::select(vec![
            Value::Null, json!(23), json!([]), json!({}), json!(""),
            json!("response."), json!("response..delta"),
            json!("response.unsafe\nvalue"), json!("foreign.delta")
        ]),
    ) {
        run(async move {
            for malformed in [
                Value::Null,
                json!([]),
                json!({}),
                json!({"type": bad_type}),
                json!({"type": "response.output_text.delta",
                    "output_index": 0, "content_index": 0, "delta": 1}),
                json!({"type": "response.completed", "response": {
                    "status": "failed", "output": []}}),
                json!({"type": "response.completed", "response": {
                    "status": "completed"}}),
            ] {
                let (result, events) = exchange(format!("{}{}",
                    extensions(std::slice::from_ref(&name)),
                    frame(malformed))).await;
                assert_eq!(result, Err(FailureKind::Protocol));
                assert!(events.iter().all(|event| !matches!(event,
                    ModelEvent::Call(_) | ModelEvent::Replay(_) |
                    ModelEvent::Finish(_))));
            }
        });
    }
}
