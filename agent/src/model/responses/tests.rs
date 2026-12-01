//! 真实协议终态、工具延迟发布及 opaque 状态隔离
use super::*;

fn model() -> ResponsesModel {
    ResponsesModel::new(&crate::HttpModelSettings {
        name: "local".into(),
        endpoint: "http://127.0.0.1:1/v1/responses".into(),
        model: "vision".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap()
}
fn completed(output: Value) -> Value {
    json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": output,
            "usage": {
                "input_tokens": 20,
                "output_tokens": 8,
                "input_tokens_details": {"cached_tokens": 12}
            }
        }
    })
}
fn call(id: &str) -> Value {
    json!({
        "type": "function_call", "id": format!("fc_{id}"),
        "call_id": id, "name": "read", "arguments": "{}",
        "status": "completed"
    })
}
#[tokio::test]
async fn completed_without_done_releases_parallel_calls_and_replay() {
    let (tx, mut rx) = mpsc::channel(16);
    let mut parser = Parser::new(&[], model().domain());
    let output = json!([
        {"type": "reasoning", "id": "rs_1", "summary": [
            {"type": "summary_text", "text": "分析摘要"}
        ], "encrypted_content": "opaque"},
        call("a"), call("b")
    ]);
    assert!(
        parser
            .frame(&completed(output.clone()).to_string(), &tx)
            .await
            .unwrap()
    );
    assert!(matches!(rx.recv().await, Some(ModelEvent::UsageDetails(_))));
    let Some(ModelEvent::Replay(state)) = rx.recv().await else {
        panic!("缺少续写状态")
    };
    assert_eq!(state.items, output.as_array().unwrap().clone());
    assert_eq!(state.summary, ["分析摘要"]);
    assert!(state.validate("foreign").is_err());
    assert!(!format!("{state:?}").contains("opaque"));
    for id in ["a", "b"] {
        let Some(ModelEvent::Call(call)) = rx.recv().await else {
            panic!("缺少工具")
        };
        assert_eq!(call.id, id);
    }
    let Some(ModelEvent::End(finish)) = rx.recv().await else {
        panic!("缺少终态")
    };
    assert_eq!(finish.reason, StopReason::ToolUse);
}
#[tokio::test]
async fn incomplete_never_releases_tools() {
    let (tx, mut rx) = mpsc::channel(16);
    let mut parser = Parser::new(&[], model().domain());
    let event = json!({
        "type": "response.incomplete",
        "response": {
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [call("a")]
        }
    });
    assert!(parser.frame(&event.to_string(), &tx).await.is_err());
    let Some(ModelEvent::End(finish)) = rx.recv().await else {
        panic!("缺少终态")
    };
    assert_eq!(finish.reason, StopReason::Length);
    assert!(rx.try_recv().is_err());
}
#[tokio::test]
async fn split_utf8_crlf_and_terminal_text_are_not_duplicated() {
    let (tx, mut rx) = mpsc::channel(16);
    let mut parser = Parser::new(&[], model().domain());
    let delta = json!({
        "type": "response.output_text.delta", "output_index": 0,
        "content_index": 0, "delta": "图"
    });
    let terminal = completed(json!([{
        "type": "message", "id": "msg_1", "role": "assistant",
        "content": [{"type": "output_text", "text": "图片"}]
    }]));
    let wire = format!("data: {delta}\r\n\r\ndata: {terminal}\r\n\r\n");
    let mut buffer = Vec::new();
    let mut ended = false;
    for byte in wire.bytes() {
        buffer.push(byte);
        ended |= drain_frames(
            &mut buffer,
            &mut parser,
            &tx,
            &crate::network_audit::Meter::default(),
        )
        .await
        .unwrap();
    }
    assert!(ended);
    drop(tx);
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let ModelEvent::Text(delta) = event {
            text.push_str(&delta);
        }
    }
    assert_eq!(text, "图片");
}
#[tokio::test]
async fn interleaved_arguments_bind_item_ids_and_wait_for_completed() {
    let (tx, mut rx) = mpsc::channel(16);
    let mut parser = Parser::new(&[], model().domain());
    for (index, id) in [(0, "a"), (1, "b")] {
        let mut item = call(id);
        item["status"] = json!("in_progress");
        item["arguments"] = json!("");
        parser
            .frame(
                &json!({
                    "type": "response.output_item.added",
                    "output_index": index, "item": item,
                })
                .to_string(),
                &tx,
            )
            .await
            .unwrap();
    }
    for delta in ["{", "}"] {
        for (index, id) in [(0, "a"), (1, "b")] {
            parser
                .frame(
                    &json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": index, "item_id": format!("fc_{id}"),
                        "delta": delta,
                    })
                    .to_string(),
                    &tx,
                )
                .await
                .unwrap();
        }
    }
    for (index, id) in [(0, "a"), (1, "b")] {
        parser
            .frame(
                &json!({
                    "type": "response.output_item.done", "output_index": index,
                    "item": call(id),
                })
                .to_string(),
                &tx,
            )
            .await
            .unwrap();
    }
    assert!(rx.try_recv().is_err(), "done不能提前发布工具");
    parser
        .frame(&completed(json!([call("a"), call("b")])).to_string(), &tx)
        .await
        .unwrap();
    drop(tx);
    let mut count = 0;
    while let Some(event) = rx.recv().await {
        if let ModelEvent::Call(_) = event {
            count += 1;
        }
    }
    assert_eq!(count, 2);
}
#[test]
fn body_replays_original_items_and_rejects_foreign_domain() {
    let model = model();
    let mut message = Message::text("assistant", "not duplicated");
    message.replay = Some(ModelReplay {
        domain: model.domain(),
        items: vec![call("a")],
        summary: vec![],
    });
    let mut request = ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![message],
        tools: vec![],
        output_limit: Some(123),
    };
    let body = model.body(&request).unwrap();
    assert_eq!(body["store"], false);
    assert_eq!(body["max_output_tokens"], 123);
    assert_eq!(body["input"], json!([call("a")]));
    request.messages[0].replay.as_mut().unwrap().domain = "other".into();
    assert!(model.body(&request).is_err());
}
