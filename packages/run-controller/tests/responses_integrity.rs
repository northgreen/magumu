//! 独立回环HTTP：终态须保留已显示正文与已完成工具，Azure仅允许补全密文。
use magumu_run_controller::{
    Error, HttpModelSettings, Message, Model, ModelEvent, ModelRequest,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn consume_request(socket: &mut TcpStream) {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut input = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let size = socket.read(&mut buffer).unwrap();
        assert!(size > 0);
        input.extend_from_slice(&buffer[..size]);
        if request_complete(&input) {
            return;
        }
        assert!(input.len() < 1_048_576, "回环请求超限");
    }
}

fn request_complete(input: &[u8]) -> bool {
    let Some(start) = input.windows(4).position(|part| part == b"\r\n\r\n")
    else {
        return false;
    };
    let head = String::from_utf8_lossy(&input[..start]);
    let length = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    input.len() >= start + 4 + length
}

fn respond(socket: &mut TcpStream, frames: Vec<Value>) {
    let body = frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>();
    write!(
        socket,
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{}",
        body.len(),
        body,
    )
    .unwrap();
}

async fn generate(
    frames: Vec<Value>,
) -> (magumu_run_controller::Result<()>, Vec<ModelEvent>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        consume_request(&mut socket);
        respond(&mut socket, frames);
    });
    let model = ResponsesModel::new(&HttpModelSettings {
        name: "test".into(),
        endpoint: format!("http://{address}/v1/responses"),
        model: "test".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(16);
    let result = model
        .generate(request(), sender, CancellationToken::new())
        .await;
    server.join().unwrap();
    let mut events = Vec::new();
    while let Some(event) = receiver.recv().await {
        events.push(event);
    }
    (result, events)
}

fn request() -> ModelRequest {
    ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![Message::text("user", "local test")],
        tools: vec![],
        output_limit: Some(128),
    }
}

fn completed(output: Vec<Value>) -> Value {
    json!({
        "type": "response.completed",
        "response": {"status": "completed", "output": output},
    })
}

fn item_done(index: usize, item: Value) -> Value {
    json!({
        "type": "response.output_item.done",
        "output_index": index,
        "item": item,
    })
}

fn tool() -> Value {
    json!({
        "id": "fc_local",
        "type": "function_call",
        "status": "completed",
        "call_id": "call_local",
        "name": "read",
        "arguments": "{\"path\":\"safe\"}",
    })
}

fn message(text: &str) -> Value {
    json!({
        "id": "msg_one",
        "type": "message",
        "status": "completed",
        "role": "assistant",
        "content": [{
            "type": "output_text",
            "text": text,
            "annotations": [],
        }],
    })
}

fn delta(content_index: usize, text: &str) -> Value {
    json!({
        "type": "response.output_text.delta",
        "output_index": 0,
        "content_index": content_index,
        "delta": text,
    })
}

fn assert_protocol_failure(
    result: magumu_run_controller::Result<()>,
    events: &[ModelEvent],
) {
    assert!(matches!(result, Err(Error::Protocol(_))), "{result:?}");
    assert!(
        !events.iter().any(|event| matches!(
            event,
            ModelEvent::Call(_) | ModelEvent::Replay(_)
        )),
        "冲突校验须先于工具及重放发布：{events:?}",
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            ModelEvent::End(finish) if finish.error().is_none()
        )),
        "冲突终态须返回协议错误：{events:?}",
    );
}

#[tokio::test]
async fn completed_cannot_erase_an_already_streamed_message() {
    let (result, events) =
        generate(vec![delta(0, "partial evidence"), completed(vec![])]).await;
    assert_protocol_failure(result, &events);
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::Text(text) if text == "partial evidence"
    )));
}

#[tokio::test]
async fn every_streamed_content_index_needs_a_matching_terminal_part() {
    let (result, events) = generate(vec![
        delta(1, "missing second part"),
        completed(vec![message("first part")]),
    ])
    .await;
    assert_protocol_failure(result, &events);
}

#[tokio::test]
async fn terminal_cannot_replace_completed_tool_identity_or_arguments() {
    for (field, value) in [
        ("id", "fc_other"),
        ("call_id", "call_other"),
        ("name", "write"),
        ("arguments", "{\"path\":\"different\"}"),
    ] {
        let mut replaced = tool();
        replaced[field] = json!(value);
        let (result, events) =
            generate(vec![item_done(0, tool()), completed(vec![replaced])])
                .await;
        assert_protocol_failure(result, &events);
    }
}

#[tokio::test]
async fn azure_may_complete_missing_reasoning_encrypted_content() {
    for encrypted in [
        None,
        Some(Value::Null),
        Some(json!("opaque-terminal-state")),
    ] {
        let mut reasoning = json!({
            "id": "rs_local",
            "type": "reasoning",
            "summary": [],
        });
        if let Some(value) = encrypted {
            reasoning["encrypted_content"] = value;
        }
        let mut enriched = reasoning.clone();
        enriched["encrypted_content"] = json!("opaque-terminal-state");
        let (result, events) = generate(vec![
            item_done(0, reasoning),
            completed(vec![enriched.clone(), tool()]),
        ])
        .await;
        assert!(result.is_ok(), "合法Azure补全须成功：{result:?}");
        assert!(events.iter().any(|event| matches!(
            event,
            ModelEvent::Replay(replay) if replay.items[0] == enriched
        )));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ModelEvent::Call(_)))
        );
    }
}

#[tokio::test]
async fn encrypted_content_can_be_completed_but_never_replaced_or_removed() {
    let reasoning = json!({
        "id": "rs_local",
        "type": "reasoning",
        "summary": [],
        "encrypted_content": "original-state",
    });
    for changed in [None, Some(json!("other-state")), Some(Value::Null)] {
        let mut terminal = reasoning.clone();
        terminal
            .as_object_mut()
            .unwrap()
            .remove("encrypted_content");
        if let Some(value) = changed {
            terminal["encrypted_content"] = value;
        }
        let (result, events) = generate(vec![
            item_done(0, reasoning.clone()),
            completed(vec![terminal, tool()]),
        ])
        .await;
        assert_protocol_failure(result, &events);
    }
}

#[tokio::test]
async fn azure_enrichment_keeps_every_other_completed_reasoning_field() {
    let reasoning = json!({
        "id": "rs_local",
        "type": "reasoning",
        "summary": [],
    });
    for (field, value) in [
        ("id", json!("rs_other")),
        ("type", json!("message")),
        (
            "summary",
            json!([{"type": "summary_text", "text": "changed"}]),
        ),
        ("status", json!("completed")),
        ("encrypted_content", json!(42)),
        ("encrypted_content", json!("")),
    ] {
        let mut changed = reasoning.clone();
        changed["encrypted_content"] = json!("opaque-terminal-state");
        changed[field] = value;
        let (result, events) = generate(vec![
            item_done(0, reasoning.clone()),
            completed(vec![changed, tool()]),
        ])
        .await;
        assert_protocol_failure(result, &events);
    }
}

#[tokio::test]
async fn terminal_conflicts_are_rejected_before_publishing_new_text() {
    let mut replaced = tool();
    replaced["arguments"] = json!("{\"path\":\"different\"}");
    let (result, events) = generate(vec![
        delta(0, "partial evidence"),
        item_done(1, tool()),
        completed(vec![message("partial evidence untrusted suffix"), replaced]),
    ])
    .await;
    assert_protocol_failure(result, &events);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "partial evidence");
}
#[path = "support/managed_http.rs"]
mod managed_http;
use managed_http::ResponsesModel;
